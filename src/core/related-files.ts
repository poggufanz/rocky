import { posix, relative } from "node:path";
import { compactSpacing, findDeclaringFilesForSymbol, readBoundedFile, type CachedFileRead } from "./anchor-status.js";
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

/** A small, deliberately incomplete recognizer for direct named imports and calls.
 * No global identifier index, recursive expansion or inferred dynamic bindings.
 */
export function resolveCallEdges(files:ReadonlyMap<string,string>, query:string): Set<string> {
  const out=new Set<string>();
  if (!/^[A-Za-z_]\w{2,95}$/.test(query)) return out;
  for (const [file,source] of files) {
    if (!source.includes(query)) continue;
    const text=compactSpacing(source.replace(/\/\*(?:[\s\S]*?\*\/|[\s\S]*$)|\/\/[^\n]*|#[^\n]*/g,""));
    const def=new RegExp("\\b(?:function|fn|def)\\s+"+query+"\\s*\\([^)]{0,400}\\)[^\\n{]{0,80}(?:\\{|\\n)");
    const match=def.exec(text);
    if (!match) continue;
    const body=text.slice(match.index+match[0].length,match.index+4096).split(/}|\n(?=\S)/)[0]!
      .replace(/"[^"\n]*"|'[^'\n]*'|\x60[^\x60\n]*\x60/g,"");
    const bind=(name:string, candidates:string[])=>{
      if (!/^[A-Za-z_]\w{0,95}$/.test(name) || !new RegExp("\\b"+name+"\\s*\\(").test(body)) return;
      const matches=candidates.filter(p=>files.has(p) &&
        new RegExp("\\b(?:function|fn|def)\\s+"+name+"\\s*\\(").test(files.get(p)!));
      if (matches.length===1) out.add(matches[0]!);
    };
    for (const m of text.matchAll(/^\s*import\s*\{([^}]{1,256})\}\s*from\s*["'](\.[^"'\n]{1,256})["']/gm)) {
      for (const name of m[1]!.split(",")) bind(name.trim(),resolveImportCandidates(file,m[2]!));
    }
    for (const m of text.matchAll(/^\s*from\s+(\w+)\s+import\s+(\w+)/gm)) {
      bind(m[2]!,[posix.join(posix.dirname(file),m[1]+".py")]);
    }
    for (const m of text.matchAll(/^\s*use\s+crate::(\w+)::(\w+)\s*;/gm)) {
      bind(m[2]!,[posix.join(file.startsWith("src/")?"src":"",m[1]+".rs")]);
    }
  }
  return out;
}

/** Sørensen–Dice overlap is a fallback for compound identifiers only. */
export function identifierMatch(query:string, text:string): number {
  const grams=(word:string)=>{
    const set=new Set<string>();
    for(let i=2;i<word.length;i++) set.add(word.slice(i-2,i+1));
    return set;
  };
  const lower=query.toLowerCase(), wanted=grams(lower);
  let best=0;
  for (const word of text.match(/\b[a-zA-Z_]\w{2,95}\b/g)?.slice(0,40) ?? []) {
    const normalized=word.toLowerCase();
    if (normalized===lower) return 1;
    if (lower.length<6 || !/[a-z][A-Z]|_/.test(word)) continue;
    const other=grams(normalized);
    let common=0;
    for(const gram of wanted) if(other.has(gram)) common++;
    const score=2*common/(wanted.size+other.size);
    if (score>=0.58 || (normalized.startsWith(lower) && lower.length>=7)) best=Math.max(best,score);
  }
  return best;
}

export interface DiffusedSymbolHit {
  file: string;
  symbol: string;
  hops: number;
  mass: number;
}

const MAX_GRAPH_SEEDS = 8;
const MAX_GRAPH_TRANSITIONS = 4;
const MAX_GRAPH_VISITED_NODES = 32;
const MAX_GRAPH_FILES_READ = 48;

const CALL_KEYWORDS = new Set([
  "if", "for", "while", "switch", "catch", "return", "throw", "typeof", "sizeof", "await",
  "new", "delete", "void", "yield", "import", "export", "function", "def", "fn", "match",
  "loop", "assert", "print", "println", "super", "this", "self", "Some", "None", "Ok", "Err",
]);

/**
 * Extract compound identifier seed candidates (`snake_case` with `_` or
 * `camelCase`/`PascalCase` with internal uppercase transition, length >= 6)
 * from a natural-language or identifier query.
 */
export function extractGraphSeedSymbols(query: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const m of query.matchAll(/\b([A-Za-z_][A-Za-z0-9_]{5,95})\b/gu)) {
    const token = m[1]!;
    if (!/[a-z][A-Z]|_/u.test(token)) continue;
    if (seen.has(token)) continue;
    seen.add(token);
    out.push(token);
    if (out.length >= MAX_GRAPH_SEEDS) break;
  }
  return out;
}

type GraphLang = "js" | "rs" | "py";

function graphLangForPath(relPath: string): GraphLang | undefined {
  const dot = relPath.lastIndexOf(".");
  if (dot < 0) return undefined;
  const ext = relPath.slice(dot + 1).toLowerCase();
  if (ext === "rs") return "rs";
  if (ext === "py") return "py";
  if (ext === "ts" || ext === "tsx" || ext === "mts" || ext === "cts"
      || ext === "js" || ext === "jsx" || ext === "mjs" || ext === "cjs") return "js";
  return undefined;
}

function stripCodeNoise(src: string, lang: GraphLang, stripStrings: boolean): string {
  const chars = new Array<string>(src.length);
  let i = 0;
  const n = src.length;
  while (i < n) {
    const ch = src[i]!;
    const next = i + 1 < n ? src[i + 1]! : "";
    // Line comments
    if (lang === "py" && ch === "#") {
      while (i < n && src[i] !== "\n") { chars[i] = " "; i += 1; }
      continue;
    }
    if (lang !== "py" && ch === "/" && next === "/") {
      while (i < n && src[i] !== "\n") { chars[i] = " "; i += 1; }
      continue;
    }
    // Block comments
    if (lang !== "py" && ch === "/" && next === "*") {
      chars[i] = " "; chars[i + 1] = " "; i += 2;
      while (i < n) {
        if (src[i] === "*" && i + 1 < n && src[i + 1] === "/") {
          chars[i] = " "; chars[i + 1] = " "; i += 2; break;
        }
        chars[i] = src[i] === "\n" ? "\n" : " ";
        i += 1;
      }
      continue;
    }
    // Triple-quoted Python strings
    if (lang === "py" && (ch === "\"" || ch === "'") && src[i + 1] === ch && src[i + 2] === ch) {
      const q = ch;
      const keep = !stripStrings;
      chars[i] = keep ? q : " "; chars[i + 1] = keep ? q : " "; chars[i + 2] = keep ? q : " "; i += 3;
      while (i < n) {
        if (src[i] === "\\" && i + 1 < n) {
          chars[i] = keep ? src[i]! : " ";
          chars[i + 1] = keep ? src[i + 1]! : (src[i + 1] === "\n" ? "\n" : " ");
          i += 2;
          continue;
        }
        if (src[i] === q && src[i + 1] === q && src[i + 2] === q) {
          chars[i] = keep ? q : " "; chars[i + 1] = keep ? q : " "; chars[i + 2] = keep ? q : " "; i += 3; break;
        }
        chars[i] = keep ? src[i]! : (src[i] === "\n" ? "\n" : " ");
        i += 1;
      }
      continue;
    }
    // Quoted strings (skip Rust lifetimes like 'a by only treating single-quote in Rust as char literal)
    const isStringStart = ch === "\"" || (lang === "js" && (ch === "'" || ch === "`")) || (lang === "py" && ch === "'");
    if (isStringStart) {
      const q = ch;
      const keep = !stripStrings;
      chars[i] = keep ? q : " "; i += 1;
      while (i < n) {
        if (src[i] === "\\" && i + 1 < n) {
          chars[i] = keep ? src[i]! : " ";
          chars[i + 1] = keep ? src[i + 1]! : (src[i + 1] === "\n" ? "\n" : " ");
          i += 2;
          continue;
        }
        if (src[i] === q) {
          chars[i] = keep ? q : " "; i += 1; break;
        }
        if (src[i] === "\n" && q !== "`") {
          chars[i] = "\n"; i += 1; break;
        }
        chars[i] = keep ? src[i]! : (src[i] === "\n" ? "\n" : " ");
        i += 1;
      }
      continue;
    }
    chars[i] = ch;
    i += 1;
  }
  return compactSpacing(chars.join(""));
}

interface SymbolTarget {
  candidates: string[];
  origSymbol: string;
}

interface ParsedFileBindings {
  imports: Map<string, SymbolTarget[]>;
  reexports: Map<string, SymbolTarget[]>;
  namespaces: Map<string, string[]>;
  wildcards: string[][];
}

function pushTarget(map: Map<string, SymbolTarget[]>, local: string, candidates: string[], origSymbol: string): void {
  if (candidates.length === 0 || local.length === 0 || origSymbol.length === 0) return;
  const list = map.get(local);
  if (list === undefined) map.set(local, [{ candidates, origSymbol }]);
  else list.push({ candidates, origSymbol });
}

function pushNamespace(map: Map<string, string[]>, alias: string, candidates: string[]): void {
  if (candidates.length === 0 || alias.length === 0) return;
  const list = map.get(alias);
  if (list === undefined) map.set(alias, [...candidates]);
  else {
    for (const c of candidates) if (!list.includes(c)) list.push(c);
  }
}

function resolveJsCandidates(fromFile: string, spec: string): string[] {
  const base = resolveImportCandidates(fromFile, spec);
  const cleanSpec = spec.replace(/\\/gu, "/").split(/[?#]/u)[0] ?? "";
  if (cleanSpec.startsWith("./") || cleanSpec.startsWith("../")) {
    const dir = posix.dirname(fromFile.replace(/\\/gu, "/").replace(/^\.\//u, ""));
    const joined = posix.normalize(dir === "." ? cleanSpec : posix.join(dir, cleanSpec));
    if (joined.length > 0 && !joined.startsWith("../") && !joined.startsWith("/")) {
      for (const extra of [`${joined}.cjs`, `${joined}.cts`, `${joined}/index.cjs`, `${joined}/index.mjs`]) {
        if (!base.includes(extra)) base.push(extra);
      }
    }
  }
  return base;
}

function resolveRustModuleCandidates(fromFile: string, segments: readonly string[]): string[] {
  const clean = fromFile.replace(/\\/gu, "/").replace(/^\.\//u, "");
  const baseName = posix.basename(clean);
  const isModRoot = baseName === "mod.rs" || baseName === "lib.rs" || baseName === "main.rs";
  let dir = posix.dirname(clean);
  if (dir === ".") dir = "";
  let idx = 0;

  if (segments[0] === "crate") {
    const srcIdx = clean.lastIndexOf("/src/");
    if (srcIdx >= 0) dir = clean.slice(0, srcIdx + 4);
    else if (clean.startsWith("src/")) dir = "src";
    else dir = "";
    idx = 1;
  } else if (segments[0] === "super") {
    let supers = 0;
    while (idx < segments.length && segments[idx] === "super") {
      supers += 1;
      idx += 1;
    }
    const stepsUp = isModRoot ? supers : supers - 1;
    for (let s = 0; s < stepsUp; s += 1) {
      if (dir.length === 0) return [];
      const nextDir = posix.dirname(dir);
      dir = nextDir === "." ? "" : nextDir;
    }
  } else if (segments[0] === "self") {
    idx = 1;
    if (!isModRoot) {
      const stem = baseName.endsWith(".rs") ? baseName.slice(0, -3) : baseName;
      const sub = dir.length > 0 ? posix.join(dir, stem) : stem;
      const rest = segments.slice(idx);
      const out: string[] = [];
      if (rest.length > 0) {
        out.push(posix.join(sub, ...rest) + ".rs", posix.join(sub, ...rest, "mod.rs"));
        out.push((dir.length > 0 ? posix.join(dir, ...rest) : posix.join(...rest)) + ".rs");
        out.push(dir.length > 0 ? posix.join(dir, ...rest, "mod.rs") : posix.join(...rest, "mod.rs"));
      }
      return out.filter((p) => p.length > 0 && !p.startsWith("../") && !p.startsWith("/"));
    }
  }

  const rest = segments.slice(idx);
  const out: string[] = [];
  const push = (p: string): void => {
    const norm = posix.normalize(p);
    if (norm.length > 0 && norm !== "." && !norm.startsWith("../") && !norm.startsWith("/") && !out.includes(norm)) {
      out.push(norm);
    }
  };
  if (rest.length === 0) {
    if (dir.length > 0) {
      push(posix.join(dir, "mod.rs"));
      push(`${dir}.rs`);
      push(posix.join(dir, "lib.rs"));
    } else {
      push("src/lib.rs");
      push("lib.rs");
    }
  } else {
    const joined = dir.length > 0 ? posix.join(dir, ...rest) : posix.join(...rest);
    push(`${joined}.rs`);
    push(posix.join(joined, "mod.rs"));
  }
  return out;
}

interface RustUseLeaf {
  segments: string[];
  alias?: string;
  wildcard?: boolean;
}

function splitTopLevelCommas(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (ch === "{") depth += 1;
    else if (ch === "}") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      const part = text.slice(start, i).trim();
      if (part.length > 0) parts.push(part);
      start = i + 1;
    }
  }
  const tail = text.slice(start).trim();
  if (tail.length > 0) parts.push(tail);
  return parts;
}

function expandRustUseTree(clause: string, prefix: readonly string[], out: RustUseLeaf[], depth = 0): void {
  if (depth > 4 || out.length >= 64) return;
  const trimmed = clause.trim().replace(/^::/u, "");
  if (trimmed.length === 0) return;
  const braceIdx = trimmed.indexOf("{");
  if (braceIdx >= 0 && trimmed.endsWith("}")) {
    const head = trimmed.slice(0, braceIdx).trim().replace(/::$/u, "");
    const nextPrefix = head.length > 0 ? [...prefix, ...head.split("::").map((s) => s.trim()).filter(Boolean)] : [...prefix];
    const inner = trimmed.slice(braceIdx + 1, -1);
    for (const item of splitTopLevelCommas(inner)) {
      expandRustUseTree(item, nextPrefix, out, depth + 1);
    }
    return;
  }
  const asMatch = /^(.+?)\s+as\s+([A-Za-z_]\w*)$/u.exec(trimmed);
  const rawPath = (asMatch ? asMatch[1]! : trimmed).trim();
  const alias = asMatch ? asMatch[2]! : undefined;
  if (rawPath === "*") {
    out.push({ segments: [...prefix], wildcard: true });
    return;
  }
  const segs = [...prefix, ...rawPath.split("::").map((s) => s.trim()).filter(Boolean)];
  if (segs.length === 0) return;
  if (segs[segs.length - 1] === "*") {
    out.push({ segments: segs.slice(0, -1), wildcard: true });
    return;
  }
  out.push({ segments: segs, alias });
}

function resolvePythonModuleCandidates(fromFile: string, moduleSpec: string): string[] {
  const clean = fromFile.replace(/\\/gu, "/").replace(/^\.\//u, "");
  let dotCount = 0;
  while (dotCount < moduleSpec.length && moduleSpec[dotCount] === ".") dotCount += 1;
  const restStr = moduleSpec.slice(dotCount);
  const segs = restStr.length > 0 ? restStr.split(".").filter(Boolean) : [];
  const out: string[] = [];
  const push = (p: string): void => {
    const norm = posix.normalize(p);
    if (norm.length > 0 && norm !== "." && !norm.startsWith("../") && !norm.startsWith("/") && !out.includes(norm)) {
      out.push(norm);
    }
  };
  let dir = posix.dirname(clean);
  if (dir === ".") dir = "";
  if (dotCount >= 1) {
    for (let up = 1; up < dotCount; up += 1) {
      if (dir.length === 0) return [];
      const next = posix.dirname(dir);
      dir = next === "." ? "" : next;
    }
    if (segs.length === 0) {
      push(dir.length > 0 ? posix.join(dir, "__init__.py") : "__init__.py");
    } else {
      const joined = dir.length > 0 ? posix.join(dir, ...segs) : posix.join(...segs);
      push(`${joined}.py`);
      push(posix.join(joined, "__init__.py"));
    }
    return out;
  }
  if (segs.length === 0) return [];
  const relJoined = posix.join(...segs);
  push(`${relJoined}.py`);
  push(posix.join(relJoined, "__init__.py"));
  push(posix.join("src", `${relJoined}.py`));
  push(posix.join("src", relJoined, "__init__.py"));
  if (dir.length > 0) {
    push(posix.join(dir, `${relJoined}.py`));
    push(posix.join(dir, relJoined, "__init__.py"));
  }
  return out;
}

function parseFileBindings(relPath: string, src: string, lang: GraphLang): ParsedFileBindings {
  const bindings: ParsedFileBindings = {
    imports: new Map(),
    reexports: new Map(),
    namespaces: new Map(),
    wildcards: [],
  };
  const clean = stripCodeNoise(src, lang, false);

  if (lang === "js") {
    // Named ESM imports: import { a, b as c } from './x'
    for (const m of clean.matchAll(/\bimport\s+(?!type\b)(?:([A-Za-z_$]\w*)\s*,\s*)?\{([^}]{1,1024})\}\s*from\s*["'](\.[^"'\r\n]+)["']/gu)) {
      const candidates = resolveJsCandidates(relPath, m[3]!);
      if (m[1]) {
        pushTarget(bindings.imports, m[1], candidates, "default");
        pushTarget(bindings.imports, m[1], candidates, m[1]);
      }
      for (const item of m[2]!.split(",")) {
        const trimmed = item.trim();
        if (trimmed.length === 0 || /^type\s+/u.test(trimmed)) continue;
        const parts = trimmed.split(/\s+as\s+/u);
        const orig = parts[0]!.trim();
        const local = (parts[1] ?? orig).trim();
        pushTarget(bindings.imports, local, candidates, orig);
      }
    }
    // Namespace ESM import: import * as ns from './x'
    for (const m of clean.matchAll(/\bimport\s+\*\s+as\s+([A-Za-z_$]\w*)\s+from\s*["'](\.[^"'\r\n]+)["']/gu)) {
      pushNamespace(bindings.namespaces, m[1]!, resolveJsCandidates(relPath, m[2]!));
    }
    // Default ESM import: import foo from './x'
    for (const m of clean.matchAll(/\bimport\s+(?!type\b)([A-Za-z_$]\w*)\s+from\s*["'](\.[^"'\r\n]+)["']/gu)) {
      const candidates = resolveJsCandidates(relPath, m[2]!);
      pushTarget(bindings.imports, m[1]!, candidates, "default");
      pushTarget(bindings.imports, m[1]!, candidates, m[1]!);
    }
    // Named ESM re-exports: export { a, b as c } from './x'
    for (const m of clean.matchAll(/\bexport\s+(?!type\b)\{([^}]{1,1024})\}\s*from\s*["'](\.[^"'\r\n]+)["']/gu)) {
      const candidates = resolveJsCandidates(relPath, m[2]!);
      for (const item of m[1]!.split(",")) {
        const trimmed = item.trim();
        if (trimmed.length === 0 || /^type\s+/u.test(trimmed)) continue;
        const parts = trimmed.split(/\s+as\s+/u);
        const orig = parts[0]!.trim();
        const exported = (parts[1] ?? orig).trim();
        pushTarget(bindings.reexports, exported, candidates, orig);
      }
    }
    // Wildcard ESM re-export: export * from './x' or export * as ns from './x'
    for (const m of clean.matchAll(/\bexport\s+\*(?:\s+as\s+([A-Za-z_$]\w*))?\s+from\s*["'](\.[^"'\r\n]+)["']/gu)) {
      const candidates = resolveJsCandidates(relPath, m[2]!);
      if (m[1]) pushNamespace(bindings.namespaces, m[1], candidates);
      else if (candidates.length > 0) bindings.wildcards.push(candidates);
    }
    // Local export { local as exported } re-exporting an imported binding
    for (const m of clean.matchAll(/\bexport\s+(?!type\b)\{([^}]{1,1024})\}(?!\s*from\b)/gu)) {
      for (const item of m[1]!.split(",")) {
        const trimmed = item.trim();
        if (trimmed.length === 0 || /^type\s+/u.test(trimmed)) continue;
        const parts = trimmed.split(/\s+as\s+/u);
        const local = parts[0]!.trim();
        const exported = (parts[1] ?? local).trim();
        for (const t of bindings.imports.get(local) ?? []) {
          pushTarget(bindings.reexports, exported, t.candidates, t.origSymbol);
        }
      }
    }
    // CommonJS destructured require: const { orig: local, foo } = require('./x')
    for (const m of clean.matchAll(/\b(?:const|let|var)\s*\{([^}]{1,1024})\}\s*=\s*require\s*\(\s*["'](\.[^"'\r\n]+)["']\s*\)/gu)) {
      const candidates = resolveJsCandidates(relPath, m[2]!);
      for (const item of m[1]!.split(",")) {
        const trimmed = item.trim();
        if (trimmed.length === 0) continue;
        const parts = trimmed.split(/\s*:\s*/u);
        const orig = parts[0]!.trim();
        const local = (parts[1] ?? orig).trim();
        pushTarget(bindings.imports, local, candidates, orig);
      }
    }
    // CommonJS namespace require: const mod = require('./x')
    for (const m of clean.matchAll(/\b(?:const|let|var)\s+([A-Za-z_$]\w*)\s*=\s*require\s*\(\s*["'](\.[^"'\r\n]+)["']\s*\)/gu)) {
      const candidates = resolveJsCandidates(relPath, m[2]!);
      pushNamespace(bindings.namespaces, m[1]!, candidates);
      pushTarget(bindings.imports, m[1]!, candidates, "default");
      pushTarget(bindings.imports, m[1]!, candidates, m[1]!);
    }
    // CommonJS module.exports = { exported: local, foo }
    for (const m of clean.matchAll(/\bmodule\.exports\s*=\s*\{([^}]{1,1024})\}/gu)) {
      for (const item of m[1]!.split(",")) {
        const trimmed = item.trim();
        if (trimmed.length === 0) continue;
        const parts = trimmed.split(/\s*:\s*/u);
        const exported = parts[0]!.trim();
        const local = (parts[1] ?? exported).trim();
        for (const t of bindings.imports.get(local) ?? []) {
          pushTarget(bindings.reexports, exported, t.candidates, t.origSymbol);
        }
      }
    }
    return bindings;
  }

  if (lang === "rs") {
    for (const m of clean.matchAll(/(?:^|[;\n}])\s*(pub(?:\s*\([^)]{0,64}\))?\s+)?use\s+([^;]{1,1024});/gu)) {
      const isPub = Boolean(m[1]);
      const leaves: RustUseLeaf[] = [];
      expandRustUseTree(m[2]!, [], leaves);
      for (const leaf of leaves) {
        if (leaf.wildcard) {
          const candidates = resolveRustModuleCandidates(relPath, leaf.segments);
          if (candidates.length > 0) bindings.wildcards.push(candidates);
          continue;
        }
        if (leaf.segments.length === 0) continue;
        const last = leaf.segments[leaf.segments.length - 1]!;
        if (last === "self") {
          const modSegs = leaf.segments.slice(0, -1);
          const alias = leaf.alias ?? modSegs[modSegs.length - 1];
          if (alias !== undefined) {
            pushNamespace(bindings.namespaces, alias, resolveRustModuleCandidates(relPath, modSegs));
          }
          continue;
        }
        const modSegs = leaf.segments.slice(0, -1);
        const orig = last;
        const local = leaf.alias ?? orig;
        const targetModCandidates = resolveRustModuleCandidates(relPath, modSegs);
        pushTarget(bindings.imports, local, targetModCandidates, orig);
        if (isPub) pushTarget(bindings.reexports, local, targetModCandidates, orig);
        // Also support `use super::mod_name;` as a module namespace for `mod_name::callee(...)`
        const asModuleCandidates = resolveRustModuleCandidates(relPath, leaf.segments);
        pushNamespace(bindings.namespaces, local, asModuleCandidates);
      }
    }
    for (const m of clean.matchAll(/(?:^|[;\n}])\s*(?:pub(?:\s*\([^)]{0,64}\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;/gu)) {
      const modName = m[1]!;
      pushNamespace(bindings.namespaces, modName, resolveRustModuleCandidates(relPath, ["self", modName]));
    }
    return bindings;
  }

  // Python
  for (const m of clean.matchAll(/^[ \t]*from\s+([.\w]+)\s+import\s+(?:\(([^)]{1,1024})\)|([^\n]+))/gmu)) {
    const modSpec = m[1]!;
    const rawList = (m[2] ?? m[3] ?? "").trim();
    const candidates = resolvePythonModuleCandidates(relPath, modSpec);
    if (rawList === "*") {
      if (candidates.length > 0) bindings.wildcards.push(candidates);
      continue;
    }
    const isBareRelative = /^\.+$/u.test(modSpec);
    for (const item of rawList.split(",")) {
      const trimmed = item.trim();
      if (trimmed.length === 0) continue;
      const parts = trimmed.split(/\s+as\s+/u);
      const orig = parts[0]!.trim();
      const local = (parts[1] ?? orig).trim();
      if (!/^[A-Za-z_]\w*$/u.test(orig) || !/^[A-Za-z_]\w*$/u.test(local)) continue;
      pushTarget(bindings.imports, local, candidates, orig);
      // Python module-scope `from ... import ...` acts as re-export when `local` is not defined locally.
      pushTarget(bindings.reexports, local, candidates, orig);
      if (isBareRelative) {
        const subModCandidates = resolvePythonModuleCandidates(relPath, `${modSpec}${orig}`);
        pushNamespace(bindings.namespaces, local, subModCandidates);
      }
    }
  }
  for (const m of clean.matchAll(/^[ \t]*import\s+([^\n]+)/gmu)) {
    for (const item of m[1]!.split(",")) {
      const trimmed = item.trim();
      if (trimmed.length === 0) continue;
      const parts = trimmed.split(/\s+as\s+/u);
      const modPath = parts[0]!.trim();
      const alias = (parts[1] ?? modPath.split(".")[0]!).trim();
      if (!/^[\w.]+$/u.test(modPath) || !/^[A-Za-z_]\w*$/u.test(alias)) continue;
      pushNamespace(bindings.namespaces, alias, resolvePythonModuleCandidates(relPath, modPath));
    }
  }
  return bindings;
}

function extractBraceBlock(cleanNoStrings: string, openBraceIdx: number): string | undefined {
  let depth = 0;
  const maxEnd = Math.min(cleanNoStrings.length, openBraceIdx + 16384);
  for (let i = openBraceIdx; i < maxEnd; i += 1) {
    const ch = cleanNoStrings[i]!;
    if (ch === "{") depth += 1;
    else if (ch === "}") {
      depth -= 1;
      if (depth === 0) return cleanNoStrings.slice(openBraceIdx + 1, i);
    }
  }
  return undefined;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

interface ExtractedDef {
  body?: string;
  aliasTarget?: string;
}

/** `stripped` is the file without comments and strings, from `stripCodeNoise(src, lang, true)`. */
function extractSymbolDefinition(stripped: string, symbol: string, lang: GraphLang): ExtractedDef | undefined {
  const esc = escapeRegExp(symbol);

  if (lang === "py") {
    const defRe = new RegExp(`^([ \\t]*)(?:async\\s+)?def\\s+${esc}\\s*\\(`, "gmu");
    const match = defRe.exec(stripped);
    if (match === null) return undefined;
    const indent = match[1]!.length;
    // Find closing `):` (handling multiline parameter lists & optional return annotation)
    let parenDepth = 1;
    let pos = match.index + match[0].length;
    while (pos < stripped.length && parenDepth > 0) {
      const ch = stripped[pos]!;
      if (ch === "(") parenDepth += 1;
      else if (ch === ")") parenDepth -= 1;
      pos += 1;
    }
    const colonIdx = stripped.indexOf(":", pos);
    if (colonIdx < 0) return undefined;
    const afterColon = stripped.slice(colonIdx + 1);
    const firstNewline = afterColon.indexOf("\n");
    const sameLine = (firstNewline >= 0 ? afterColon.slice(0, firstNewline) : afterColon).trim();
    if (sameLine.length > 0) return { body: sameLine };
    if (firstNewline < 0) return { body: "" };
    const restLines = afterColon.slice(firstNewline + 1).split("\n");
    const bodyLines: string[] = [];
    for (const line of restLines) {
      if (line.trim().length === 0) {
        bodyLines.push(line);
        continue;
      }
      const lineIndent = /^([ \t]*)/u.exec(line)![1]!.length;
      if (lineIndent <= indent) break;
      bodyLines.push(line);
      if (bodyLines.length >= 256) break;
    }
    return { body: bodyLines.join("\n") };
  }

  if (lang === "rs") {
    const fnRe = new RegExp(
      `(?:^|[\\n;{])[ \\t]*(?:pub(?:\\s*\\([^)]{0,64}\\))?\\s+)?(?:async\\s+)?(?:const\\s+)?(?:unsafe\\s+)?fn\\s+${esc}\\s*(?:<[^>]{0,200}>)?\\s*\\([^)]{0,2000}\\)(?:\\s*->\\s*[^{;]{0,200})?(?:\\s*where\\s+[^{;]{0,300})?\\s*\\{`,
      "u",
    );
    const match = fnRe.exec(stripped);
    if (match === null) return undefined;
    const openIdx = match.index + match[0].length - 1;
    const body = extractBraceBlock(stripped, openIdx);
    return body !== undefined ? { body } : undefined;
  }

  // TS / JS function declaration
  const fnRe = new RegExp(
    `(?:^|[\\n;{])[ \\t]*(?:export\\s+(?:default\\s+)?)?(?:async\\s+)?function\\s+${esc}\\s*(?:<[^>\\n]{0,200}>)?\\s*\\([^)]{0,2000}\\)(?:\\s*:\\s*[^{=;]{0,200})?\\s*\\{`,
    "u",
  );
  const fnMatch = fnRe.exec(stripped);
  if (fnMatch !== null) {
    const body = extractBraceBlock(stripped, fnMatch.index + fnMatch[0].length - 1);
    if (body !== undefined) return { body };
  }

  // TS / JS const/let/var arrow or function expression
  const varFnRe = new RegExp(
    `(?:^|[\\n;])[ \\t]*(?:export\\s+)?(?:const|let|var)\\s+${esc}(?:\\s*:\\s*[^=\\n]{0,200})?\\s*=\\s*(?:async\\s+)?(?:function\\s*\\([^)]{0,2000}\\)(?:\\s*:\\s*[^{;]{0,200})?\\s*\\{|(?:<[^>\\n]{0,200}>)?\\s*(?:\\([^)]{0,2000}\\)|[A-Za-z_$]\\w*)(?:\\s*:\\s*[^=>{;]{0,200})?\\s*=>\\s*)`,
    "u",
  );
  const varMatch = varFnRe.exec(stripped);
  if (varMatch !== null) {
    const afterIdx = varMatch.index + varMatch[0].length;
    if (varMatch[0].endsWith("{")) {
      const body = extractBraceBlock(stripped, afterIdx - 1);
      if (body !== undefined) return { body };
    } else if (stripped[afterIdx] === "{") {
      const body = extractBraceBlock(stripped, afterIdx);
      if (body !== undefined) return { body };
    } else {
      const exprSlice = stripped.slice(afterIdx, afterIdx + 1024);
      const endMatch = /[;\n]/u.exec(exprSlice);
      return { body: endMatch ? exprSlice.slice(0, endMatch.index) : exprSlice };
    }
  }

  // TS / JS direct identifier alias: export const foo = bar;
  const aliasRe = new RegExp(
    `(?:^|[\\n;])[ \\t]*(?:export\\s+)?(?:const|let|var)\\s+${esc}(?:\\s*:\\s*[^=\\n]{0,120})?\\s*=\\s*([A-Za-z_$]\\w*)\\s*(?:[;\\n]|$)`,
    "u",
  );
  const aliasMatch = aliasRe.exec(stripped);
  if (aliasMatch !== null) return { aliasTarget: aliasMatch[1]! };

  // TS / JS class/object method
  const methodRe = new RegExp(
    `^[ \\t]*(?:public\\s+|private\\s+|protected\\s+|static\\s+|readonly\\s+|async\\s+)*${esc}\\s*(?:<[^>\\n]{0,120}>)?\\s*\\([^)]{0,2000}\\)(?:\\s*:\\s*[^{;]{0,160})?\\s*\\{`,
    "mu",
  );
  const methodMatch = methodRe.exec(stripped);
  if (methodMatch !== null) {
    const body = extractBraceBlock(stripped, methodMatch.index + methodMatch[0].length - 1);
    if (body !== undefined) return { body };
  }

  return undefined;
}

/**
 * Exact 4-language (TS/JS/Rust/Python) symbol-tracked 1–3 hop (up to 4 transitions
 * through barrel re-exports) call/re-export graph diffusion.
 * Tracks exact `(file, symbol)` pairs to eliminate distractor-import fanout while
 * honoring strict node/file/transition budgets and shared `fileCache` isolation.
 */
export function diffuseSymbolGraph(
  cwd: string,
  seedSymbols: readonly string[],
  fileCache: Map<string, CachedFileRead>,
): DiffusedSymbolHit[] {
  if (seedSymbols.length === 0) return [];

  const loadedFiles = new Map<string, string>();
  const parsedCache = new Map<string, ParsedFileBindings>();
  let filesRead = 0;

  const loadExisting = (relPath: string): string | undefined => {
    const norm = relPath.replace(/\\/gu, "/").replace(/^\.\//u, "");
    const already = loadedFiles.get(norm);
    if (already !== undefined) return already;
    if (filesRead >= MAX_GRAPH_FILES_READ) return undefined;
    const read = readBoundedFile(cwd, norm, fileCache);
    if (!read.exists || read.content.length === 0) return undefined;
    filesRead += 1;
    loadedFiles.set(norm, read.content);
    return read.content;
  };

  const resolveFirstExisting = (candidates: readonly string[]): string | undefined => {
    for (const cand of candidates) {
      const norm = cand.replace(/\\/gu, "/").replace(/^\.\//u, "");
      if (loadedFiles.has(norm)) return norm;
      if (filesRead >= MAX_GRAPH_FILES_READ) return undefined;
      const read = readBoundedFile(cwd, norm, fileCache);
      if (read.exists && read.content.length > 0) {
        filesRead += 1;
        loadedFiles.set(norm, read.content);
        return norm;
      }
    }
    return undefined;
  };

  const getBindings = (relPath: string, src: string, lang: GraphLang): ParsedFileBindings => {
    const cached = parsedCache.get(relPath);
    if (cached !== undefined) return cached;
    const parsed = parseFileBindings(relPath, src, lang);
    parsedCache.set(relPath, parsed);
    return parsed;
  };

  const strippedCache = new Map<string, string>();
  const definitionCache = new Map<string, ExtractedDef | undefined>();
  const getDefinition = (relPath: string, src: string, symbol: string, lang: GraphLang): ExtractedDef | undefined => {
    if (!src.includes(symbol)) return undefined;
    const key = `${relPath}\0${symbol}`;
    if (definitionCache.has(key)) return definitionCache.get(key);
    let stripped = strippedCache.get(relPath);
    if (stripped === undefined) {
      stripped = stripCodeNoise(src, lang, true);
      strippedCache.set(relPath, stripped);
    }
    const definition = extractSymbolDefinition(stripped, symbol, lang);
    definitionCache.set(key, definition);
    return definition;
  };

  interface FrontierItem {
    file: string;
    symbol: string;
    hops: number;
    mass: number;
  }

  const queue: FrontierItem[] = [];
  const visited = new Map<string, { file: string; symbol: string; hops: number; mass: number }>();

  for (const seed of seedSymbols.slice(0, MAX_GRAPH_SEEDS)) {
    const seedFiles = findDeclaringFilesForSymbol(cwd, seed, fileCache, 4);
    for (const file of seedFiles) {
      const norm = file.replace(/\\/gu, "/").replace(/^\.\//u, "");
      const key = `${norm}\0${seed}`;
      if (visited.has(key) || visited.size >= MAX_GRAPH_VISITED_NODES) continue;
      const node = { file: norm, symbol: seed, hops: 0, mass: 1 };
      visited.set(key, node);
      queue.push(node);
    }
  }

  let head = 0;
  while (head < queue.length) {
    const current = queue[head++]!;
    if (current.hops >= MAX_GRAPH_TRANSITIONS) continue;
    const lang = graphLangForPath(current.file);
    if (lang === undefined) continue;
    const src = loadExisting(current.file);
    if (src === undefined) continue;

    const bindings = getBindings(current.file, src, lang);
    const def = getDefinition(current.file, src, current.symbol, lang);
    const outgoing: Array<{ file: string; symbol: string }> = [];
    const seenEdge = new Set<string>();
    const addEdge = (nextFile: string | undefined, nextSym: string): void => {
      if (nextFile === undefined || nextSym.length === 0) return;
      if (nextFile === current.file && nextSym === current.symbol) return;
      const edgeKey = `${nextFile}\0${nextSym}`;
      if (seenEdge.has(edgeKey)) return;
      seenEdge.add(edgeKey);
      outgoing.push({ file: nextFile, symbol: nextSym });
    };

    if (def !== undefined && def.aliasTarget !== undefined) {
      for (const t of bindings.imports.get(def.aliasTarget) ?? []) {
        addEdge(resolveFirstExisting(t.candidates), t.origSymbol);
      }
      if (outgoing.length === 0 && getDefinition(current.file, src, def.aliasTarget, lang) !== undefined) {
        addEdge(current.file, def.aliasTarget);
      }
    } else if (def !== undefined && def.body !== undefined) {
      const body = def.body;
      // 1. Dotted namespace calls: ns.callee(...)
      for (const m of body.matchAll(/\b([A-Za-z_$]\w*)\s*\.\s*([A-Za-z_$]\w*)\s*\(/gu)) {
        const ns = m[1]!;
        const member = m[2]!;
        const nsCands = bindings.namespaces.get(ns);
        if (nsCands !== undefined) {
          addEdge(resolveFirstExisting(nsCands), member);
        }
      }
      // 2. Rust path calls: mod_name::callee(...) or super::mod_name::callee(...)
      if (lang === "rs") {
        for (const m of body.matchAll(/\b([A-Za-z_]\w*(?:::[A-Za-z_]\w*)+)\s*(?:::<[^>{;]{0,120}>)?\s*\(/gu)) {
          const segs = m[1]!.split("::");
          const fnName = segs[segs.length - 1]!;
          const modSegs = segs.slice(0, -1);
          if (modSegs.length === 1 && bindings.namespaces.has(modSegs[0]!)) {
            addEdge(resolveFirstExisting(bindings.namespaces.get(modSegs[0]!)!), fnName);
          } else {
            addEdge(resolveFirstExisting(resolveRustModuleCandidates(current.file, modSegs)), fnName);
          }
        }
      }
      // 3. Direct function calls: callee(...)
      for (const m of body.matchAll(/(?<![.\w:$])([A-Za-z_$]\w*)\s*(?:<[^>\n;]{0,80}>)?\s*\(/gu)) {
        const callee = m[1]!;
        if (CALL_KEYWORDS.has(callee)) continue;
        const imported = bindings.imports.get(callee);
        if (imported !== undefined) {
          for (const t of imported) {
            addEdge(resolveFirstExisting(t.candidates), t.origSymbol);
          }
        } else if (callee !== current.symbol && getDefinition(current.file, src, callee, lang) !== undefined) {
          addEdge(current.file, callee);
        } else if (bindings.wildcards.length > 0) {
          for (const wcCands of bindings.wildcards) {
            const wcFile = resolveFirstExisting(wcCands);
            if (wcFile === undefined) continue;
            const wcSrc = loadExisting(wcFile);
            const wcLang = graphLangForPath(wcFile);
            if (wcSrc !== undefined && wcLang !== undefined && getDefinition(wcFile, wcSrc, callee, wcLang) !== undefined) {
              addEdge(wcFile, callee);
            }
          }
        }
      }
    } else {
      // Not defined as a function in `current.file` -> check barrel / re-export bindings!
      const reexported = bindings.reexports.get(current.symbol);
      if (reexported !== undefined) {
        for (const t of reexported) {
          addEdge(resolveFirstExisting(t.candidates), t.origSymbol);
        }
      } else if (bindings.wildcards.length > 0) {
        for (const wcCands of bindings.wildcards) {
          const wcFile = resolveFirstExisting(wcCands);
          if (wcFile === undefined) continue;
          const wcSrc = loadExisting(wcFile);
          const wcLang = graphLangForPath(wcFile);
          if (wcSrc === undefined || wcLang === undefined) continue;
          const wcBindings = getBindings(wcFile, wcSrc, wcLang);
          if (getDefinition(wcFile, wcSrc, current.symbol, wcLang) !== undefined || wcBindings.reexports.has(current.symbol)) {
            addEdge(wcFile, current.symbol);
          }
        }
      }
    }

    if (outgoing.length === 0) continue;
    const nextHops = current.hops + 1;
    const nextMass = current.mass / outgoing.length;
    for (const edge of outgoing) {
      const key = `${edge.file}\0${edge.symbol}`;
      const existing = visited.get(key);
      if (existing !== undefined) {
        if (nextHops < existing.hops) {
          existing.hops = nextHops;
          existing.mass = Math.max(existing.mass, nextMass);
        } else if (nextHops === existing.hops) {
          existing.mass = Math.min(1, existing.mass + nextMass);
        }
        continue;
      }
      if (visited.size >= MAX_GRAPH_VISITED_NODES) break;
      const nextNode = { file: edge.file, symbol: edge.symbol, hops: nextHops, mass: nextMass };
      visited.set(key, nextNode);
      queue.push(nextNode);
    }
  }

  const hits: DiffusedSymbolHit[] = [];
  for (const node of visited.values()) {
    if (node.hops >= 1) hits.push(node);
  }
  hits.sort((a, b) => a.hops - b.hops || b.mass - a.mass || a.file.localeCompare(b.file) || a.symbol.localeCompare(b.symbol));
  return hits;
}
