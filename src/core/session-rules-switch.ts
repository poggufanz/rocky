import { lstatSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** Marker file under ROCKY_HOME. Absent means off, which is the default. */
export const SESSION_RULES_MARKER = "session-rules-on";
export const SESSION_RULES_ENV = "ROCKY_SESSION_RULES";

function markerPath(rockyHome: string): string {
  return join(rockyHome, SESSION_RULES_MARKER);
}

/** `ROCKY_SESSION_RULES=on|off` wins over the marker; any other value is ignored. */
export function sessionRulesEnvOverride(env: NodeJS.ProcessEnv): boolean | undefined {
  const value = env[SESSION_RULES_ENV];
  return value === "on" ? true : value === "off" ? false : undefined;
}

export function sessionRulesEnabled(env: NodeJS.ProcessEnv, rockyHome: string): boolean {
  const override = sessionRulesEnvOverride(env);
  if (override !== undefined) return override;
  try {
    return lstatSync(markerPath(rockyHome)).isFile();
  } catch {
    return false;
  }
}

/** Creates or removes the marker. Throws when something other than a regular file is in the way. */
export function setSessionRules(rockyHome: string, enabled: boolean): void {
  const marker = markerPath(rockyHome);
  let present = false;
  try {
    if (!lstatSync(marker).isFile()) throw new Error(`${SESSION_RULES_MARKER} must be a regular file`);
    present = true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  if (enabled === present) return;
  if (!enabled) {
    rmSync(marker);
    return;
  }
  mkdirSync(rockyHome, { recursive: true, mode: 0o700 });
  writeFileSync(marker, "", { flag: "wx", mode: 0o600 });
}
