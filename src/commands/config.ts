import { Buffer } from "node:buffer";
import {
  loadConfig,
  saveConfigAtomic,
  type AiConfig,
  type DecisionConfig,
  type DecisionEngineName,
  type Exposure,
  type JevProviderName,
  type RockyConfigV1,
} from "../core/config.js";
import { DEFAULT_WATCH_NOTIFY } from "../core/config-read.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { hasSettingsFile, readSettings, writeSettings, type GuiSettings } from "../gui/settings.js";
import { InvalidByokEndpointError, validateByokEndpoint, validateByokEndpointWithDns } from "../ai/byok-endpoint.js";
import { detail, say } from "../ui/rocky.js";

export const CONFIG_PATCH_MAX_BYTES = 16 * 1024;

const USAGE = "usage: rocky config get --json | set --stdin --json";

const ALLOWED_PATCH_KEYS: ReadonlySet<string> = new Set([
  "ai_enabled",
  "ai_model",
  "ai_exposure",
  "decision_engine",
  "jev_provider",
  "watch_notify",
  "check_registry",
  "byok_provider",
  "byok_endpoint",
  "byok_model",
  "set_byok_key",
  "clear_byok_key",
  "set_jev_key",
  "clear_jev_key",
  "set_openrouter_key",
  "clear_openrouter_key",
]);

export interface PublicDeskConfig {
  ai_enabled: boolean;
  ai_provider: "ollama" | "none";
  ai_model: string;
  ai_exposure: Exposure;
  decision_engine: DecisionEngineName;
  jev_provider: JevProviderName | null;
  watch_notify: boolean;
  check_registry: boolean;
  byok_provider: GuiSettings["provider"] | "";
  byok_endpoint: string;
  byok_model: string;
  has_byok_key: boolean;
  has_jev_key: boolean;
  has_openrouter_key: boolean;
  jev_key_env_override: boolean;
  openrouter_key_env_override: boolean;
}

export interface ConfigPatch {
  ai_enabled?: boolean;
  ai_model?: string;
  ai_exposure?: Exposure;
  decision_engine?: DecisionEngineName;
  jev_provider?: JevProviderName;
  watch_notify?: boolean;
  check_registry?: boolean;
  byok_provider?: GuiSettings["provider"] | "";
  byok_endpoint?: string;
  byok_model?: string;
  set_byok_key?: string;
  clear_byok_key?: boolean;
  set_jev_key?: string;
  clear_jev_key?: boolean;
  set_openrouter_key?: string;
  clear_openrouter_key?: boolean;
}

export interface ConfigCommandDeps {
  env?: NodeJS.ProcessEnv;
  stdinBytes?: Buffer;
  out?: (line: string) => void;
}

function usage(): number {
  say("The config command needs get --json or set --stdin --json.");
  detail(USAGE);
  return 2;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function validateBooleanField(obj: Record<string, unknown>, key: string): boolean | undefined {
  if (!Object.hasOwn(obj, key) || obj[key] === undefined) return undefined;
  const val = obj[key];
  if (typeof val !== "boolean") throw new Error(`"${key}" must be a boolean.`);
  return val;
}

function validateStringField(obj: Record<string, unknown>, key: string): string | undefined {
  if (!Object.hasOwn(obj, key) || obj[key] === undefined) return undefined;
  const val = obj[key];
  if (typeof val !== "string") throw new Error(`"${key}" must be a string.`);
  return val;
}

export function parseConfigPatch(raw: unknown): ConfigPatch {
  if (!isPlainObject(raw)) {
    throw new Error("Config patch must be a JSON object.");
  }
  for (const key of Object.keys(raw)) {
    if (!ALLOWED_PATCH_KEYS.has(key)) {
      throw new Error(`Unknown config patch field "${key}".`);
    }
  }

  const ai_enabled = validateBooleanField(raw, "ai_enabled");
  const ai_model = validateStringField(raw, "ai_model");
  const ai_exposure_raw = validateStringField(raw, "ai_exposure");
  let ai_exposure: Exposure | undefined;
  if (ai_exposure_raw !== undefined) {
    if (ai_exposure_raw !== "sanitized" && ai_exposure_raw !== "raw") {
      throw new Error(`Invalid ai_exposure "${ai_exposure_raw}".`);
    }
    ai_exposure = ai_exposure_raw;
  }

  const decision_engine_raw = validateStringField(raw, "decision_engine");
  let decision_engine: DecisionEngineName | undefined;
  if (decision_engine_raw !== undefined) {
    if (decision_engine_raw !== "heuristic" && decision_engine_raw !== "local" && decision_engine_raw !== "jev") {
      throw new Error(`Invalid decision_engine "${decision_engine_raw}".`);
    }
    decision_engine = decision_engine_raw;
  }

  const jev_provider_raw = validateStringField(raw, "jev_provider");
  let jev_provider: JevProviderName | undefined;
  if (jev_provider_raw !== undefined) {
    if (jev_provider_raw !== "typesafe" && jev_provider_raw !== "openrouter") {
      throw new Error(`Invalid jev_provider "${jev_provider_raw}".`);
    }
    jev_provider = jev_provider_raw;
  }

  const watch_notify = validateBooleanField(raw, "watch_notify");
  const check_registry = validateBooleanField(raw, "check_registry");

  const byok_provider_raw = validateStringField(raw, "byok_provider");
  let byok_provider: GuiSettings["provider"] | "" | undefined;
  if (byok_provider_raw !== undefined) {
    if (
      byok_provider_raw !== "openai"
      && byok_provider_raw !== "anthropic"
      && byok_provider_raw !== "openrouter"
      && byok_provider_raw !== ""
    ) {
      throw new Error(`Invalid byok_provider "${byok_provider_raw}".`);
    }
    byok_provider = byok_provider_raw;
  }

  const byok_endpoint = validateStringField(raw, "byok_endpoint");
  if (byok_endpoint !== undefined && byok_endpoint.trim().length > 0) {
    const check = validateByokEndpoint(byok_endpoint);
    if (!check.ok) {
      throw new Error(check.error);
    }
  }
  const byok_model = validateStringField(raw, "byok_model");

  const set_byok_key = validateStringField(raw, "set_byok_key");
  const clear_byok_key = validateBooleanField(raw, "clear_byok_key");
  const set_jev_key = validateStringField(raw, "set_jev_key");
  const clear_jev_key = validateBooleanField(raw, "clear_jev_key");
  const set_openrouter_key = validateStringField(raw, "set_openrouter_key");
  const clear_openrouter_key = validateBooleanField(raw, "clear_openrouter_key");

  return {
    ...(ai_enabled === undefined ? {} : { ai_enabled }),
    ...(ai_model === undefined ? {} : { ai_model }),
    ...(ai_exposure === undefined ? {} : { ai_exposure }),
    ...(decision_engine === undefined ? {} : { decision_engine }),
    ...(jev_provider === undefined ? {} : { jev_provider }),
    ...(watch_notify === undefined ? {} : { watch_notify }),
    ...(check_registry === undefined ? {} : { check_registry }),
    ...(byok_provider === undefined ? {} : { byok_provider }),
    ...(byok_endpoint === undefined ? {} : { byok_endpoint }),
    ...(byok_model === undefined ? {} : { byok_model }),
    ...(set_byok_key === undefined ? {} : { set_byok_key }),
    ...(clear_byok_key === undefined ? {} : { clear_byok_key }),
    ...(set_jev_key === undefined ? {} : { set_jev_key }),
    ...(clear_jev_key === undefined ? {} : { clear_jev_key }),
    ...(set_openrouter_key === undefined ? {} : { set_openrouter_key }),
    ...(clear_openrouter_key === undefined ? {} : { clear_openrouter_key }),
  };
}

export function buildPublicDeskConfig(env: NodeJS.ProcessEnv = process.env): PublicDeskConfig {
  const paths = resolveRockyPaths(env);
  const loaded = loadConfig(paths.config);
  if (loaded.status === "invalid") {
    throw new Error(`Configuration file is invalid: ${loaded.error}`);
  }
  const cfg = loaded.config;
  const gui = readSettings(env);
  const guiPresent = hasSettingsFile(env);

  return {
    ai_enabled: cfg.ai.enabled,
    ai_provider: cfg.ai.enabled ? cfg.ai.provider : "none",
    ai_model: cfg.ai.enabled ? cfg.ai.model : "",
    ai_exposure: cfg.ai.enabled ? cfg.ai.exposure : "sanitized",
    decision_engine: cfg.decision?.engine ?? "heuristic",
    jev_provider: cfg.decision?.jevProvider ?? null,
    watch_notify: cfg.watch?.notify ?? DEFAULT_WATCH_NOTIFY,
    check_registry: cfg.check?.registry ?? false,
    byok_provider: guiPresent ? gui.provider : "",
    byok_endpoint: gui.endpoint,
    byok_model: gui.model,
    has_byok_key: gui.key.length > 0,
    has_jev_key: gui.jevKey.length > 0,
    has_openrouter_key: gui.openRouterKey.length > 0,
    jev_key_env_override: (env.TYPESAFE_API_KEY ?? "").trim().length > 0,
    openrouter_key_env_override: (env.OPENROUTER_API_KEY ?? "").trim().length > 0,
  };
}

export function applyConfigPatch(
  patch: ConfigPatch,
  env: NodeJS.ProcessEnv = process.env,
): PublicDeskConfig {
  const paths = resolveRockyPaths(env);
  const loaded = loadConfig(paths.config);
  if (loaded.status === "invalid") {
    throw new Error(`Configuration file is invalid: ${loaded.error}`);
  }

  const touchesMainConfig =
    patch.ai_enabled !== undefined
    || patch.ai_model !== undefined
    || patch.ai_exposure !== undefined
    || patch.decision_engine !== undefined
    || patch.jev_provider !== undefined
    || patch.watch_notify !== undefined
    || patch.check_registry !== undefined;

  if (touchesMainConfig) {
    const cur = loaded.config;
    const nextAiEnabled = patch.ai_enabled ?? cur.ai.enabled;
    const prevModel = cur.ai.enabled ? cur.ai.model : "";
    const prevExposure = cur.ai.enabled ? cur.ai.exposure : "sanitized";
    const nextModel = (patch.ai_model ?? prevModel).trim();
    const nextExposure = patch.ai_exposure ?? prevExposure;

    let nextAi: AiConfig;
    if (nextAiEnabled) {
      if (nextModel.length === 0) {
        throw new Error("ai_model is required when ai_enabled is true.");
      }
      nextAi = {
        enabled: true,
        provider: "ollama",
        model: nextModel,
        exposure: nextExposure,
      };
    } else {
      nextAi = { enabled: false };
    }

    let nextDecision: DecisionConfig | undefined = cur.decision;
    if (patch.decision_engine !== undefined || patch.jev_provider !== undefined) {
      const engine = patch.decision_engine ?? cur.decision?.engine ?? "heuristic";
      const jevProvider = patch.jev_provider ?? cur.decision?.jevProvider;
      nextDecision = jevProvider === undefined ? { engine } : { engine, jevProvider };
    }

    const nextWatch = patch.watch_notify === undefined ? cur.watch : { notify: patch.watch_notify };
    const nextCheck = patch.check_registry === undefined ? cur.check : { registry: patch.check_registry };

    const nextConfig: RockyConfigV1 = {
      version: 1,
      ai: nextAi,
      ...(nextWatch === undefined ? {} : { watch: nextWatch }),
      ...(nextCheck === undefined ? {} : { check: nextCheck }),
      ...(nextDecision === undefined ? {} : { decision: nextDecision }),
    };
    saveConfigAtomic(nextConfig, paths.config);
  }

  const touchesGuiSettings =
    patch.byok_provider !== undefined
    || patch.byok_endpoint !== undefined
    || patch.byok_model !== undefined
    || patch.set_byok_key !== undefined
    || patch.clear_byok_key === true
    || patch.set_jev_key !== undefined
    || patch.clear_jev_key === true
    || patch.set_openrouter_key !== undefined
    || patch.clear_openrouter_key === true;

  if (touchesGuiSettings) {
    const guiPatch: Partial<GuiSettings> = {};
    if (patch.byok_provider !== undefined && patch.byok_provider !== "") {
      guiPatch.provider = patch.byok_provider;
    }
    if (patch.byok_endpoint !== undefined) guiPatch.endpoint = patch.byok_endpoint;
    if (patch.byok_model !== undefined) guiPatch.model = patch.byok_model;

    if (patch.clear_byok_key === true) {
      guiPatch.key = "";
    } else if (patch.set_byok_key !== undefined) {
      guiPatch.key = patch.set_byok_key;
    }

    if (patch.clear_jev_key === true) {
      guiPatch.jevKey = "";
    } else if (patch.set_jev_key !== undefined) {
      guiPatch.jevKey = patch.set_jev_key;
    }

    if (patch.clear_openrouter_key === true) {
      guiPatch.openRouterKey = "";
    } else if (patch.set_openrouter_key !== undefined) {
      guiPatch.openRouterKey = patch.set_openrouter_key;
    }

    writeSettings(guiPatch, env);
  }

  return buildPublicDeskConfig(env);
}

async function readBoundedStdin(maxBytes: number): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of process.stdin) {
    const buf = typeof chunk === "string" ? Buffer.from(chunk, "utf8") : Buffer.from(chunk as Uint8Array);
    total += buf.byteLength;
    if (total > maxBytes) {
      throw new Error(`Config patch exceeds ${maxBytes} byte stdin limit.`);
    }
    chunks.push(buf);
  }
  return Buffer.concat(chunks);
}

function hasExactFlags(args: readonly string[], expected: readonly string[]): boolean {
  if (args.length !== expected.length) return false;
  const seen = new Set<string>();
  for (const arg of args) {
    if (!expected.includes(arg) || seen.has(arg)) return false;
    seen.add(arg);
  }
  return seen.size === expected.length;
}

/** `rocky config get --json | set --stdin --json`. */
export async function configCommand(
  argv: readonly string[],
  deps: ConfigCommandDeps = {},
): Promise<number> {
  const env = deps.env ?? process.env;
  const out = deps.out ?? ((line: string) => console.log(line));
  const [subcommand, ...args] = argv;

  if (subcommand === "get") {
    if (!hasExactFlags(args, ["--json"])) return usage();
    try {
      const config = buildPublicDeskConfig(env);
      out(JSON.stringify(config));
      return 0;
    } catch (error) {
      say(error instanceof Error ? error.message : "Could not read configuration.");
      return 1;
    }
  }

  if (subcommand === "set") {
    if (!hasExactFlags(args, ["--stdin", "--json"])) return usage();
    try {
      const rawBytes = deps.stdinBytes ?? await readBoundedStdin(CONFIG_PATCH_MAX_BYTES);
      if (rawBytes.byteLength > CONFIG_PATCH_MAX_BYTES) {
        throw new Error(`Config patch exceeds ${CONFIG_PATCH_MAX_BYTES} byte stdin limit.`);
      }
      const parsedJson = JSON.parse(rawBytes.toString("utf8")) as unknown;
      const patch = parseConfigPatch(parsedJson);
      if (patch.byok_endpoint !== undefined && patch.byok_endpoint.trim().length > 0) {
        const check = await validateByokEndpointWithDns(patch.byok_endpoint);
        if (!check.ok) {
          throw new InvalidByokEndpointError(check.error);
        }
      }
      const updated = applyConfigPatch(patch, env);
      out(JSON.stringify(updated));
      return 0;
    } catch (error) {
      // Never include raw stdin or patch fields in error output because secrets may be present.
      const msg = error instanceof SyntaxError
        ? "Invalid JSON config patch."
        : error instanceof Error
          ? error.message
          : "Could not update configuration.";
      say(msg);
      return 1;
    }
  }

  return usage();
}
