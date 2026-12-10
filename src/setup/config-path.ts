import { realpathSync } from "node:fs";
import { posix, win32 } from "node:path";
import { isStrictlyUnder } from "../core/fs-safety.js";
import { canonicalPath } from "../core/memory-read.js";
import { isCanonicalAbsoluteDirectory } from "./claude-code.js";

export { isStrictlyUnder };

export type LocationRefusal = "not-canonical" | "outside-home" | "symlink" | "missing" | "no-harness-file";

export function realpath(value: string, resolve: (path: string) => string = realpathSync): string | undefined {
  try {
    return resolve(value);
  } catch {
    return undefined;
  }
}

/** A missing parent stays for the caller's existence check. */
export function validateDefaultParent(
  parent: string,
  { home, platform }: { home: string; platform: NodeJS.Platform },
): LocationRefusal | undefined {
  const api = platform === "win32" ? win32 : posix;
  if (!isCanonicalAbsoluteDirectory(parent, api)) return "not-canonical";
  const real = realpath(parent);
  if (real === undefined) return undefined;
  if (canonicalPath(real, { platform }) !== canonicalPath(parent, { platform })) return "symlink";
  const homeReal = realpath(home);
  if (homeReal === undefined) return "outside-home";
  const atHome = canonicalPath(real, { platform }) === canonicalPath(homeReal, { platform });
  return atHome || isStrictlyUnder(real, homeReal, platform) ? undefined : "outside-home";
}
