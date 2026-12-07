import { posix, relative } from "node:path";
import { readBoundedFile, type CachedFileRead } from "./anchor-status.js";
import { canonicalPath } from "./memory-read.js";

const MAX_IMPORTS_PER_FILE = 64;
const MAX_SPECIFIER_CHARS = 256;
export const MAX_BARREL_IMPORTS = 8;

const IMPORT_FROM_RE = /\b(?:import|export)\s+(?:type\s+)?(?:[\s\S]{0,240}?\s+from\s+)?["'](\.[^"'\r\n]+)["']/gu;
const REQUIRE_CALL_RE = /\brequire\s*\(\s*["'](\.[^"'\r\n]+)["']\s*\)/gu;
const DYNAMIC_IMPORT_RE = /\bimport\s*\(\s*["'](\.[^"'\r\n]+)["']\s*\)/gu;

const JS_LIKE_EXT_RE = /\.(?:m?js|cjs|jsx)$/iu;
const HAS_EXT_RE = /\/[^/]+\.[A-Za-z0-9]+$/u;
const BARREL_BASENAME_RE = /^index\.(?:ts|js|mts|mjs)$/iu;

/** Extract up to MAX_IMPORTS_PER_FILE unique relative import/export specifiers from source text. */
export function extractRelativeImports(content: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const add = (spec: string | undefined): void => {
    if (spec === undefined || spec.length === 0 || spec.length > MAX_SPECIFIER_CHARS) return;
    if (!spec.startsWith("./") && !spec.startsWith("../")) return;
    if (seen.has(spec) || out.length >= MAX_IMPORTS_PER_FILE) return;
    seen.add(spec);
    out.push(spec);
  };
  for (const m of content.matchAll(IMPORT_FROM_RE)) add(m[1]);
  for (const m of content.matchAll(REQUIRE_CALL_RE)) add(m[1]);
  for (const m of content.matchAll(DYNAMIC_IMPORT_RE)) add(m[1]);
  return out;
}

/**
 * Resolve one relative import specifier from `fromRelPath` (POSIX repo-relative)
 * into candidate repo-relative paths, mapping TypeScript ESM `.js` specifiers to
 * `.ts`/`.tsx`/`.mts` as well as extensionless and index targets.
 */
export function resolveImportCandidates(fromRelPath: string, specifier: string): string[] {
  const cleanFrom = fromRelPath.replace(/\\/gu, "/").replace(/^\.\//u, "");
  const cleanSpec = specifier.replace(/\\/gu, "/").split(/[?#]/u)[0] ?? "";
  if (cleanSpec.length === 0) return [];
  const baseDir = posix.dirname(cleanFrom);
  const joined = posix.normalize(baseDir === "." ? cleanSpec : posix.join(baseDir, cleanSpec));
  if (joined === "" || joined === "." || joined.startsWith("../") || joined.startsWith("/")) return [];

  const candidates: string[] = [];
  const push = (p: string): void => {
    if (!candidates.includes(p)) candidates.push(p);
  };

  if (JS_LIKE_EXT_RE.test(joined)) {
    const stem = joined.replace(JS_LIKE_EXT_RE, "");
    push(`${stem}.ts`);
    push(`${stem}.tsx`);
    push(`${stem}.mts`);
    push(`${stem}.cts`);
    push(joined);
  } else if (!HAS_EXT_RE.test(`/${joined}`)) {
    push(`${joined}.ts`);
    push(`${joined}.tsx`);
    push(`${joined}.mts`);
    push(`${joined}.js`);
    push(`${joined}.mjs`);
    push(`${joined}/index.ts`);
    push(`${joined}/index.tsx`);
    push(`${joined}/index.js`);
  } else {
    push(joined);
  }
  return candidates;
}

/** Repo-relative POSIX path when `inputPath` sits inside `cwd`, else undefined. */
export function toRepoRelative(cwd: string, inputPath: string): string | undefined {
  const trimmed = inputPath.trim();
  if (trimmed.length === 0) return undefined;
  const targetCanon = canonicalPath(trimmed, { cwd });
  const cwdCanon = canonicalPath(cwd);
  if (targetCanon.length === 0 || cwdCanon.length === 0) return undefined;
  const rel = relative(cwdCanon, targetCanon).replace(/\\/gu, "/");
  if (rel.length === 0 || rel === "." || rel.startsWith("../") || rel === ".." || /^[A-Za-z]:/u.test(rel) || rel.startsWith("/")) {
    return undefined;
  }
  return rel;
}

/**
 * Canonicalized candidate paths imported by `fromRelPath` (1 bounded read via
 * the shared query `fileCache`, zero extra filesystem stats).
 */
export function outgoingImportTargets(
  cwd: string,
  fromRelPath: string,
  fileCache: Map<string, CachedFileRead>,
): Set<string> {
  const out = new Set<string>();
  const file = readBoundedFile(cwd, fromRelPath, fileCache);
  if (!file.exists || file.content.length === 0) return out;
  for (const spec of extractRelativeImports(file.content)) {
    for (const candidate of resolveImportCandidates(fromRelPath, spec)) {
      const canon = canonicalPath(candidate, { cwd });
      if (canon.length > 0) out.add(canon);
    }
  }
  return out;
}

/** True when `fromRelPath` contains a relative import whose resolved candidates include `targetCanon`. */
export function fileImportsTarget(
  cwd: string,
  fromRelPath: string,
  targetCanon: string,
  fileCache: Map<string, CachedFileRead>,
): boolean {
  const file = readBoundedFile(cwd, fromRelPath, fileCache);
  if (!file.exists || file.content.length === 0) return false;
  for (const spec of extractRelativeImports(file.content)) {
    for (const candidate of resolveImportCandidates(fromRelPath, spec)) {
      if (canonicalPath(candidate, { cwd }) === targetCanon) return true;
    }
  }
  return false;
}

/**
 * True when `relPath` is a barrel file (`index.ts`/`index.js`/`index.mts`/`index.mjs`)
 * that imports or re-exports more than `MAX_BARREL_IMPORTS` relative modules.
 * Used to stop global barrels from acting as `imported_by` fan-out bridges.
 */
export function isHighFanOutBarrel(
  cwd: string,
  relPath: string,
  fileCache: Map<string, CachedFileRead>,
): boolean {
  const clean = relPath.replace(/\\/gu, "/");
  if (!BARREL_BASENAME_RE.test(posix.basename(clean))) return false;
  const file = readBoundedFile(cwd, relPath, fileCache);
  if (!file.exists || file.content.length === 0) return false;
  return extractRelativeImports(file.content).length > MAX_BARREL_IMPORTS;
}
