/**
 * BYOK configuration, kept beside rocky's memory rather than in the browser.
 *
 * The page never receives the key back. It learns only whether one is stored,
 * which is all it needs to decide whether to offer the ask control.
 */
import { randomBytes } from "node:crypto";
import {
  chmodSync,
  closeSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import {
  InvalidByokEndpointError,
  normalizedEndpointOrigin,
  validateByokEndpoint,
  validateByokEndpointWithDns,
} from "../ai/byok-endpoint.js";
import { resolveRockyPaths } from "../core/state-paths.js";

export interface GuiSettings {
  /**
   * Main LLM provider. `openrouter` unifies the dash: the stored `key` below
   * IS the OpenRouter credential, driving BOTH the /api/ask LLM path and the
   * Jev decision path (typesafe/jev-1.13 behind the same key) — no Jev key,
   * no second OpenRouter key, no jevProvider selection needed in this mode.
   */
  provider: "openai" | "anthropic" | "openrouter";
  endpoint: string;
  model: string;
  /** Main-provider key. In unified `openrouter` mode this is the shared credential. */
  key: string;
  /** Jev (TypeSafe) key, stored server-side only. Env TYPESAFE_API_KEY wins when set. */
  jevKey: string;
  /** OpenRouter key, stored server-side only. Env OPENROUTER_API_KEY wins when set. */
  openRouterKey: string;
  /**
   * The teach spec's output language: id reads teach-agent.md, en its twin.
   * English unless a stored `"id"` says otherwise, so a fresh home and an old
   * file with no usable `lang` both read as `"en"`.
   */
  lang: "id" | "en";
}

/** What the page is allowed to see: everything except the secret itself. */
export interface PublicSettings {
  provider: GuiSettings["provider"];
  endpoint: string;
  model: string;
  lang: GuiSettings["lang"];
  hasKey: boolean;
  /** Presence only: the Jev key value never travels to the page. */
  hasJevKey: boolean;
  /** Presence only: the OpenRouter key value never travels to the page. */
  hasOpenRouterKey: boolean;
}

const EMPTY: GuiSettings = { provider: "openai", endpoint: "", model: "", key: "", jevKey: "", openRouterKey: "", lang: "en" };

export function settingsPath(env: NodeJS.ProcessEnv = process.env): string {
  return join(resolveRockyPaths(env).home, "gui.json");
}

export function hasSettingsFile(env: NodeJS.ProcessEnv = process.env): boolean {
  return existsSync(settingsPath(env));
}

export function readSettings(env: NodeJS.ProcessEnv = process.env): GuiSettings {
  try {
    const parsed = JSON.parse(readFileSync(settingsPath(env), "utf8")) as Partial<GuiSettings>;
    return {
      provider: parsed.provider === "anthropic" ? "anthropic" : parsed.provider === "openrouter" ? "openrouter" : "openai",
      endpoint: typeof parsed.endpoint === "string" ? parsed.endpoint : "",
      model: typeof parsed.model === "string" ? parsed.model : "",
      key: typeof parsed.key === "string" ? parsed.key : "",
      jevKey: typeof parsed.jevKey === "string" ? parsed.jevKey : "",
      openRouterKey: typeof parsed.openRouterKey === "string" ? parsed.openRouterKey : "",
      lang: parsed.lang === "id" ? "id" : "en",
    };
  } catch {
    // no file, unreadable file, bad json: an unset config, not an error
    return { ...EMPTY };
  }
}

export function publicSettings(settings: GuiSettings): PublicSettings {
  return {
    provider: settings.provider,
    endpoint: settings.endpoint,
    model: settings.model,
    lang: settings.lang,
    hasKey: settings.key.length > 0,
    hasJevKey: settings.jevKey.length > 0,
    hasOpenRouterKey: settings.openRouterKey.length > 0,
  };
}

/**
 * Writes the config atomically with mode 0600. An absent `key` leaves the
 * stored one alone when the endpoint origin does not change; changing the
 * endpoint origin without supplying a new `key` clears the stored key so
 * credentials cannot be redirected to a different host. An empty string is
 * an explicit erase.
 */
export function writeSettings(
  patch: Partial<GuiSettings>,
  env: NodeJS.ProcessEnv = process.env,
): GuiSettings {
  const current = readSettings(env);
  let nextEndpoint = current.endpoint;
  let endpointOriginChanged = false;
  if (typeof patch.endpoint === "string") {
    const trimmed = patch.endpoint.trim();
    if (trimmed.length > 0) {
      const check = validateByokEndpoint(trimmed);
      if (!check.ok) {
        throw new InvalidByokEndpointError(check.error);
      }
    }
    nextEndpoint = trimmed;
    endpointOriginChanged = normalizedEndpointOrigin(current.endpoint) !== normalizedEndpointOrigin(nextEndpoint);
  }

  const nextKey = typeof patch.key === "string"
    ? patch.key
    : endpointOriginChanged
      ? ""
      : current.key;

  const next: GuiSettings = {
    provider: patch.provider === "anthropic" ? "anthropic" : patch.provider === "openrouter" ? "openrouter" : patch.provider === "openai" ? "openai" : current.provider,
    endpoint: nextEndpoint,
    model: typeof patch.model === "string" ? patch.model : current.model,
    key: nextKey,
    jevKey: typeof patch.jevKey === "string" ? patch.jevKey : current.jevKey,
    openRouterKey: typeof patch.openRouterKey === "string" ? patch.openRouterKey : current.openRouterKey,
    lang: patch.lang === "en" ? "en" : patch.lang === "id" ? "id" : current.lang,
  };

  const target = settingsPath(env);
  mkdirSync(dirname(target), { recursive: true });
  const temp = `${target}.${randomBytes(16).toString("hex")}.tmp`;
  let descriptor: number | undefined;
  try {
    // 0600: a key on disk is readable by its owner and nobody else.
    descriptor = openSync(temp, "wx", 0o600);
    writeFileSync(descriptor, `${JSON.stringify(next, null, 2)}\n`, "utf8");
    fsyncSync(descriptor);
    closeSync(descriptor);
    descriptor = undefined;
    try {
      chmodSync(temp, 0o600);
    } catch {
      // Best-effort on platforms where POSIX mode bits are advisory.
    }
    renameSync(temp, target);
    return next;
  } catch (error) {
    try {
      if (descriptor !== undefined) closeSync(descriptor);
    } catch {
      // Preserve the write error while attempting cleanup.
    }
    try {
      rmSync(temp, { force: true });
    } catch {
      // Cleanup failure must not replace the write error.
    }
    throw error;
  }
}

/**
 * Async wrapper around `writeSettings` that validates any non-empty BYOK
 * endpoint with DNS resolution before persisting `gui.json`.
 */
export async function writeSettingsAsync(
  patch: Partial<GuiSettings>,
  env: NodeJS.ProcessEnv = process.env,
): Promise<GuiSettings> {
  if (typeof patch.endpoint === "string") {
    const trimmed = patch.endpoint.trim();
    if (trimmed.length > 0) {
      const check = await validateByokEndpointWithDns(trimmed);
      if (!check.ok) {
        throw new InvalidByokEndpointError(check.error);
      }
    }
  }
  return writeSettings(patch, env);
}
