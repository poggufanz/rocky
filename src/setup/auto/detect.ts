import { lstatSync, readFileSync, realpathSync, statSync } from "node:fs";
import { dirname, join, posix, win32 } from "node:path";
import * as hostPath from "node:path";
import { canonicalPath } from "../../core/memory-read.js";
import { isCanonicalAbsoluteDirectory, isCanonicalAbsoluteFile } from "../claude-code.js";
import { resolveAntigravityMcpPath } from "../harness-antigravity.js";
import { resolveCodexHome } from "../harness-codex.js";
import { COPILOT_MCP_CONFIG, resolveCopilotConfigPath } from "../harness-copilot-cli.js";
import { CURSOR_EXECUTABLES, isCursorInstallPath, resolveCursorMcpPath } from "../harness-cursor.js";
import { resolveGeminiSettingsPath } from "../harness-gemini-cli.js";
import { MCP_HARNESS_IDS } from "../harness-mcp-dispatch.js";
import { opencodePluginPath, resolveOpencodeConfigPath } from "../harness-opencode.js";
import { piAgentDir } from "../harness-pi.js";
import type { AutoHarnessId } from "./state.js";

export interface DetectEnv {
  home: string;
  env: NodeJS.ProcessEnv;
  platform: NodeJS.Platform;
  appData?: string;
  fileExists(path: string): boolean;
  isFile(path: string): boolean;
  /** An injected resolver must return the same path for aliases of an existing directory. */
  realPath?(path: string): string | undefined;
  /** Supplies Linux-format mount information in tests. */
  readMountInfo?(): string;
}

export interface DetectedHarness {
  id: AutoHarnessId;
  via: "binary" | "config-only";
}

export type LocationRefusal = "not-canonical" | "outside-home" | "symlink" | "missing" | "no-harness-file";

const WINDOWS_SUFFIXES = [".exe", ".com", ".cmd"] as const;

/**
 * File-existence lookup only: a shim counts as found without being run, so an
 * unfetchable or failing binary cannot make a harness look absent. A directory
 * with a matching name is not a binary.
 */
export function findOnPath(name: string, d: DetectEnv): string | undefined {
  const api = d.platform === "win32" ? win32 : posix;
  const suffixes = d.platform === "win32" ? WINDOWS_SUFFIXES : [""];
  const rawPath = typeof d.env.PATH === "string"
    ? d.env.PATH
    : d.platform === "win32" && typeof d.env.Path === "string" ? d.env.Path : "";
  for (const dir of rawPath.split(api.delimiter)) {
    if (dir.length === 0) continue;
    for (const suffix of suffixes) {
      const candidate = api.join(dir, `${name}${suffix}`);
      if (d.isFile(candidate)) return candidate;
    }
  }
  return undefined;
}

interface HarnessProbe {
  binaries: readonly string[];
  acceptBinary?(name: string, path: string): boolean;
  configPresent(d: DetectEnv): boolean;
}

function resolverInput(d: DetectEnv): {
  env: NodeJS.ProcessEnv;
  home: string;
  platform: NodeJS.Platform;
  appData?: string;
} {
  return { env: d.env, home: d.home, platform: d.platform, appData: d.appData };
}

export function hasAntigravityProfile(d: DetectEnv): boolean {
  return d.fileExists(join(d.home, ".gemini", "antigravity-cli"))
    || d.fileExists(join(d.home, ".gemini", "antigravity-ide"));
}

const PROBES: Record<AutoHarnessId, HarnessProbe> = {
  "claude-code": {
    binaries: ["claude"],
    configPresent: (d) => d.fileExists(join(d.home, ".claude")) || d.fileExists(join(d.home, ".claude.json")),
  },
  codex: {
    binaries: ["codex"],
    configPresent: (d) => d.fileExists(resolveCodexHome(resolverInput(d))) || knownCodexRuntimeHomes(d).length > 0,
  },
  opencode: {
    binaries: ["opencode"],
    configPresent: (d) => d.fileExists(dirname(resolveOpencodeConfigPath(resolverInput(d))))
      || d.fileExists(dirname(dirname(opencodePluginPath(d)))),
  },
  "gemini-cli": {
    binaries: ["gemini"],
    configPresent: (d) => d.fileExists(dirname(resolveGeminiSettingsPath(d)))
      || d.fileExists(join(d.home, ".gemini")),
  },
  "copilot-cli": {
    binaries: ["copilot"],
    configPresent: (d) => d.fileExists(dirname(resolveCopilotConfigPath(resolverInput(d)))),
  },
  cursor: {
    binaries: CURSOR_EXECUTABLES,
    acceptBinary: (name, path) => name !== "agent" || isCursorInstallPath(realpath(path, realpathSync.native) ?? ""),
    configPresent: (d) => d.fileExists(dirname(resolveCursorMcpPath(d.home)))
      || (typeof d.env.CURSOR_HOME === "string" && validateConfigLocation("cursor", d.env.CURSOR_HOME, d).ok),
  },
  pi: {
    binaries: ["pi"],
    configPresent: (d) => d.fileExists(piAgentDir("pi", d)),
  },
  omp: {
    binaries: ["omp"],
    configPresent: (d) => d.fileExists(piAgentDir("omp", d)),
  },
  antigravity: {
    binaries: ["agy"],
    configPresent: (d) => d.fileExists(dirname(resolveAntigravityMcpPath(d.home, d.fileExists)))
      || hasAntigravityProfile(d),
  },
};

/** Keep the MCP registration order, then include hook-only hosts. */
export const AUTO_HARNESSES: readonly AutoHarnessId[] = [
  ...MCP_HARNESS_IDS.filter((id): id is AutoHarnessId => Object.hasOwn(PROBES, id)), "omp",
];

export function detectHarnesses(d: DetectEnv): DetectedHarness[] {
  const found: DetectedHarness[] = [];
  for (const harness of AUTO_HARNESSES) {
    const probe = PROBES[harness];
    if (probe.binaries.some((binary) => {
      const path = findOnPath(binary, d);
      return path !== undefined && probe.acceptBinary?.(binary, path) !== false;
    })) {
      found.push({ id: harness, via: "binary" });
    } else if (probe.configPresent(d)) {
      found.push({ id: harness, via: "config-only" });
    }
  }
  return found;
}

const CODEX_DIRECTORY_MARKERS = ["config.toml", "hooks.json"] as const;

const DIRECTORY_MARKERS: Partial<Record<AutoHarnessId, readonly string[]>> = {
  "claude-code": [".claude.json", "settings.json"],
  "copilot-cli": [COPILOT_MCP_CONFIG, "config.json"],
  cursor: ["mcp.json", "hooks.json"],
};

function orcaCodexRuntimeHome(d: DetectEnv): string {
  const base = d.platform === "win32" ? d.appData ?? join(d.home, "AppData", "Roaming")
    : d.platform === "darwin" ? join(d.home, "Library", "Application Support")
    : d.env.XDG_CONFIG_HOME || join(d.home, ".config");
  return join(base, "orca", "codex-runtime-home", "home");
}

export function knownCodexRuntimeHomes(d: DetectEnv): string[] {
  const candidate = orcaCodexRuntimeHome(d);
  return d.fileExists(candidate) && validateCodexConfigLocation(candidate, d).ok ? [candidate] : [];
}

function directoryIdentity(path: string, d: DetectEnv): string | undefined {
  try {
    if (d.realPath !== undefined) return d.realPath(path);
    const { dev, ino } = statSync(path, { bigint: true });
    // A resolved spelling alone may differ for aliases on a case-insensitive volume.
    return dev !== 0n && ino !== 0n ? `inode:${dev}:${ino}` : realpathSync.native(path);
  } catch {
    return undefined;
  }
}

function crossesMountBoundary(resolved: string, home: string, d: DetectEnv): boolean {
  const mountInfo = d.readMountInfo?.()
    ?? (process.platform === "linux" ? readFileSync("/proc/self/mountinfo", "utf8") : "");
  const mountPoints = new Set<string>();
  for (const line of mountInfo.split("\n")) {
    const mountPoint = line.split(" ", 5)[4];
    if (mountPoint !== undefined) {
      mountPoints.add(mountPoint.replace(/\\([0-7]{3})/gu, (_, octal: string) =>
        String.fromCharCode(Number.parseInt(octal, 8))));
    }
  }

  const { dev } = statSync(home, { bigint: true });
  for (let path = resolved; path !== home; path = dirname(path)) {
    if (mountPoints.has(path) || statSync(path, { bigint: true }).dev !== dev) return true;
  }
  return false;
}

export function inspectCodexHome(
  value: string,
  d: DetectEnv,
): { ok: true; identity: string } | { ok: false; reason: LocationRefusal } {
  if (!isCanonicalAbsoluteDirectory(value, hostPath)) return { ok: false, reason: "not-canonical" };
  const identity = directoryIdentity(value, d);
  if (identity === undefined) return { ok: false, reason: "missing" };
  try {
    for (let path = value; ; path = dirname(path)) {
      const entry = lstatSync(path);
      if (entry.isSymbolicLink()) return { ok: false, reason: "symlink" };
      if (!entry.isDirectory()) return { ok: false, reason: "no-harness-file" };
      if (dirname(path) === path) break;
    }
  } catch {
    return { ok: false, reason: "missing" };
  }

  // Directory identities can be shared across mounts, so confinement uses resolved paths.
  const resolved = realpath(value, realpathSync.native);
  if (resolved === undefined) return { ok: false, reason: "missing" };
  const home = realpath(d.home, realpathSync.native);
  if (home === undefined) return { ok: false, reason: "outside-home" };
  // A nested bind mount can resolve beneath home while still referring to home itself.
  const homeIdentity = directoryIdentity(d.home, d);
  if (homeIdentity === undefined || identity === homeIdentity) return { ok: false, reason: "outside-home" };
  const homePrefix = home.endsWith(hostPath.sep) ? home : `${home}${hostPath.sep}`;
  if (resolved !== home && resolved.startsWith(homePrefix)) {
    try {
      // Same-device bind mounts still appear in Linux mountinfo.
      if (!crossesMountBoundary(resolved, home, d)) return { ok: true, identity };
    } catch {
      // Confinement could not be established.
    }
  }
  return { ok: false, reason: "outside-home" };
}

export function hasCodexHomeMarker(home: string): boolean {
  return CODEX_DIRECTORY_MARKERS.some((marker) => {
    try {
      return lstatSync(join(home, marker), { throwIfNoEntry: false })?.isFile() === true;
    } catch {
      return false;
    }
  });
}

export function validateCodexConfigLocation(
  value: string,
  d: DetectEnv,
): { ok: true; identity: string; requireMarker: boolean } | { ok: false; reason: LocationRefusal } {
  const checked = inspectCodexHome(value, d);
  if (!checked.ok) return checked;
  const orcaPath = orcaCodexRuntimeHome(d);
  const orcaHome = value === orcaPath ? checked : inspectCodexHome(orcaPath, d);
  const requireMarker = orcaHome.ok && orcaHome.identity === checked.identity;
  // Codex can create hooks.json in an ordinary default home. Orca needs a marker first.
  const valid = requireMarker ? hasCodexHomeMarker(value)
    : value === resolveCodexHome(resolverInput(d))
      || CODEX_DIRECTORY_MARKERS.some((marker) => d.fileExists(join(value, marker)));
  return valid ? { ...checked, requireMarker } : { ok: false, reason: "no-harness-file" };
}

function realpath(value: string, resolve: (path: string) => string = realpathSync): string | undefined {
  try {
    return resolve(value);
  } catch {
    return undefined;
  }
}

function isStrictlyUnder(child: string, parent: string, platform: NodeJS.Platform): boolean {
  const api = platform === "win32" ? win32 : posix;
  const relative = api.relative(parent, child);
  return relative !== "" && relative !== ".." && !relative.startsWith(`..${api.sep}`) && !api.isAbsolute(relative);
}

/**
 * A default (non-env) target is created under a directory Rocky derives itself.
 * That parent must be a canonical absolute path, its own real path, and inside
 * the user's home; a missing parent stays for the caller's existence check.
 */
export function validateDefaultParent(parent: string, d: DetectEnv): LocationRefusal | undefined {
  const api = d.platform === "win32" ? win32 : posix;
  if (!isCanonicalAbsoluteDirectory(parent, api)) return "not-canonical";
  const real = realpath(parent);
  if (real === undefined) return undefined;
  if (canonicalPath(real, { platform: d.platform }) !== canonicalPath(parent, { platform: d.platform })) {
    return "symlink";
  }
  const homeReal = realpath(d.home);
  if (homeReal === undefined) return "outside-home";
  const atHome = canonicalPath(real, { platform: d.platform }) === canonicalPath(homeReal, { platform: d.platform });
  return atHome || isStrictlyUnder(real, homeReal, d.platform) ? undefined : "outside-home";
}

/**
 * Config locations are written by the engine later, so they must be canonical,
 * non-symlinked, and confined to the user's home before anything mutates them.
 */
export function validateConfigLocation(
  harness: AutoHarnessId,
  value: string,
  d: DetectEnv,
): { ok: true; location: string } | { ok: false; reason: LocationRefusal } {
  if (harness === "codex") {
    const checked = validateCodexConfigLocation(value, d);
    return checked.ok ? { ok: true, location: value } : checked;
  }

  const api = d.platform === "win32" ? win32 : posix;
  const piExtension = harness === "pi" || harness === "omp";
  const markers = DIRECTORY_MARKERS[harness];
  const canonical = markers === undefined && !piExtension
    ? isCanonicalAbsoluteFile(value, api)
    : isCanonicalAbsoluteDirectory(value, api);
  if (!canonical) return { ok: false, reason: "not-canonical" };

  const real = realpath(value);
  if (real === undefined) return { ok: false, reason: "missing" };
  if (api.relative(value, real) !== "") return { ok: false, reason: "symlink" };

  const homeReal = realpath(d.home);
  if (homeReal === undefined || !isStrictlyUnder(real, homeReal, d.platform)) {
    return { ok: false, reason: "outside-home" };
  }

  if (piExtension) {
    const agent = piAgentDir(harness, d, value);
    if (!["settings.json", "extensions"].some((name) => d.fileExists(api.join(agent, name)))) {
      return { ok: false, reason: "no-harness-file" };
    }
  }
  if (markers !== undefined && !markers.some((marker) => d.fileExists(api.join(value, marker)))) {
    return { ok: false, reason: "no-harness-file" };
  }
  return { ok: true, location: value };
}
