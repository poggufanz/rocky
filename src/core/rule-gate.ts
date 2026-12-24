import { Buffer } from "node:buffer";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";
import { basename, isAbsolute, posix, relative, resolve } from "node:path";
import {
  MAX_ANCHOR_HASH_BYTES,
  captureFileAnchors,
  evaluateRationaleStanding,
  extractPredicateSignature,
  findExclusiveQuantifier,
  foldRationaleLifecycle,
  hasWholeWord,
  isTestFilePath,
  type CachedFileRead,
} from "./anchor-status.js";
import { similarity, tokens } from "./fingerprint.js";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "./fs-safety.js";
import {
  MAX_CLAIM_SYMBOLS,
  MAX_WITNESS_TOKEN_CHARS,
  SAFE_ID_PATTERN,
  isLifecycleRationaleSource,
  isSafeRepoRelativePath,
  sameCwd,
  type CodeCitation,
  type MemoryRecord,
  type RationaleFileAnchor,
} from "./memory-read.js";
import { redactSecretsAtBoundary, sanitizeTestimony } from "./redact.js";
import { explainContentHash } from "./teach.js";

export const CLAIM_MIN_BYTES = 40;
export const CLAIM_MAX_BYTES = 440;
export const QUOTE_MIN_BYTES = 16;
export const QUOTE_MAX_BYTES = 200;
export const MAX_FILES = 3;
export const MAX_QUOTES = 3;
export const MAX_WITNESS_TOKENS = 6;
export const DEDUP_JACCARD_THRESHOLD = 0.75;
export const DEFAULT_CAP_WINDOW_MS = 24 * 60 * 60 * 1000;
export const DEFAULT_MAX_IN_WINDOW = 15;

export interface ProposalQuoteInput { path: string; text: string; digest?: string; lineStart?: number }
export interface ProposalInput {
  claim: string;
  files: readonly string[];
  quotes: readonly ProposalQuoteInput[];
  supersedes?: string;
}
export type RuleGateRejectCode =
  | "invalid_claim_bounds" | "invalid_files" | "invalid_quotes" | "secret_in_quote" | "quote_not_found"
  | "file_too_large" | "unsafe_path" | "low_specificity" | "unknown_claim_symbol" | "duplicate" | "rate_limited"
  | "unanchored_exclusive" | "invalid_supersedes";
export interface RuleGateRejectDiagnostics {
  existingId?: string;
  fileIndex?: number;
  quoteIndex?: number;
  quoteIssue?: "path_not_in_files" | "invalid_text" | "bounds" | "ambiguous";
  claimBytes?: number;
  quoteBytes?: number;
  unknownSymbol?: string;
  matchedQuantifier?: string;
  specificityTarget?: "quote" | "claim";
  quoteCommentOnly?: boolean;
  suggestedSymbols?: string[];
}
export type RuleGateResult =
  | {
      ok: true;
      excerpt: string;
      files: string[];
      anchors: RationaleFileAnchor[];
      citations: CodeCitation[];
      claimSymbols?: string[];
      proposedSupersedes?: string;
      /** True when a closed-world exclusive claim was recorded without a test-file quote (candidate tier). */
      exclusiveWarning?: true;
    }
  | ({ ok: false; code: RuleGateRejectCode; reason: string } & RuleGateRejectDiagnostics);
export interface RuleGateContext {
  cwd: string;
  records: readonly MemoryRecord[];
  now: number;
  capWindowMs?: number;
  maxInWindow?: number;
}

const KEYWORDS = new Set([
  "const", "let", "var", "return", "function", "import", "export", "from", "true", "false", "null",
  "undefined", "string", "number", "boolean", "async", "await", "class", "interface", "type", "new",
  "this", "void", "default", "else", "while", "for", "if", "switch", "catch", "throw", "typeof", "super",
]);

const RUNTIME_GLOBALS = new Set([
  "Math", "Array", "Object", "Promise", "Number", "String", "Boolean", "Error", "TypeError", "RangeError",
  "SyntaxError", "RegExp", "Date", "JSON", "Map", "Set", "WeakMap", "WeakSet", "Buffer", "Symbol", "BigInt",
  "Intl", "URL", "URLSearchParams", "console", "process", "Infinity", "NaN", "globalThis", "Uint8Array",
  "Record", "Partial", "Readonly", "Pick", "Omit", "Required", "ReturnType", "Parameters", "Awaited",
  "parseInt", "parseFloat", "isNaN", "isFinite", "setTimeout", "clearTimeout", "setInterval", "clearInterval",
  "encodeURIComponent", "decodeURIComponent", "fs", "path",
  "AbortSignal", "AbortController", "TextEncoder", "TextDecoder", "Headers", "Request", "Response", "fetch",
  "Event", "EventTarget", "ReadableStream", "WritableStream", "TransformStream", "structuredClone", "crypto",
  "queueMicrotask",
]);

const STD_METHODS = new Set([
  "slice", "trim", "trimStart", "trimEnd", "join", "map", "filter", "push", "pop", "shift", "unshift", "split",
  "startsWith", "endsWith", "includes", "replace", "replaceAll", "match", "matchAll", "test", "exec",
  "toLowerCase", "toUpperCase", "padStart", "padEnd", "toString", "valueOf", "has", "get", "set", "delete",
  "add", "clear", "keys", "values", "entries", "forEach", "some", "every", "find", "findIndex", "reduce",
  "sort", "indexOf", "lastIndexOf", "concat", "flat", "flatMap", "from", "isArray", "max", "min", "floor",
  "ceil", "round", "abs", "isSafeInteger", "isFinite", "isNaN", "all", "allSettled", "race", "any", "resolve",
  "reject", "then", "catch", "finally", "parse", "stringify", "assign", "freeze", "exists", "readFile",
  "writeFile", "mkdir", "rm", "stat", "lstat", "readdir", "utimes", "mkdtemp",
]);

// Require '(' immediately after the identifier (no whitespace) so English
// parentheticals like "negative sign (so ...)" are never mistaken for calls.
const CALL_SYMBOL_RE = /(?<![\w$.])([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\(/gu;
const BACKTICK_IDENT_RE = /`([A-Za-z_$][\w$]*)`/gu;
const BARE_IDENT_RE = /(?<![\w$])([A-Za-z_$][\w$]*)(?![\w$])/gu;

function existsInAnyFile(contents: ReadonlyMap<string, string>, symbol: string): boolean {
  for (const content of contents.values()) {
    if (hasWholeWord(content, symbol)) return true;
  }
  return false;
}

/**
 * Single-pass O(N) stripper for comments, string/template literals, and regex
 * literals so prose/string contents like `"[REDACTED]"` or regex fragments like
 * `/private_?key/` are not mistaken for code identifiers.
 */
function stripLiteralsAndComments(source: string): string {
  const out: string[] = [];
  const len = source.length;
  let i = 0;
  let prevNonWs = "";
  const regexAllowedAfter = new Set(["", "(", "[", "{", ",", ";", ":", "=", "!", "&", "|", "?", "+", "-", "*", "%", "^", "~", "<", ">", "\n"]);
  while (i < len) {
    const ch = source[i]!;
    const next = i + 1 < len ? source[i + 1]! : "";
    // Line comment
    if (ch === "/" && next === "/") {
      i += 2;
      while (i < len && source[i] !== "\n") i += 1;
      out.push(" ");
      continue;
    }
    // Block comment
    if (ch === "/" && next === "*") {
      i += 2;
      while (i + 1 < len && !(source[i] === "*" && source[i + 1] === "/")) i += 1;
      i = Math.min(len, i + 2);
      out.push(" ");
      continue;
    }
    // Single, double, or template string literal (for templates, keep `${...}` expressions)
    if (ch === "'" || ch === "\"" || ch === "`") {
      const quote = ch;
      i += 1;
      out.push(" ");
      while (i < len) {
        const c = source[i]!;
        if (c === "\\") { i += 2; continue; }
        if (quote === "`" && c === "$" && i + 1 < len && source[i + 1] === "{") {
          i += 2;
          let depth = 1;
          while (i < len && depth > 0) {
            const tc = source[i]!;
            if (tc === "{") depth += 1;
            else if (tc === "}") depth -= 1;
            if (depth > 0) out.push(tc);
            i += 1;
          }
          out.push(" ");
          continue;
        }
        if (c === quote) { i += 1; break; }
        i += 1;
      }
      prevNonWs = "\"";
      continue;
    }
    // Heuristic regex literal when '/' follows an operator/delimiter
    if (ch === "/" && regexAllowedAfter.has(prevNonWs)) {
      let j = i + 1;
      let inClass = false;
      let closed = false;
      while (j < len && source[j] !== "\n" && source[j] !== "\r") {
        const rc = source[j]!;
        if (rc === "\\") { j += 2; continue; }
        if (rc === "[") inClass = true;
        else if (rc === "]") inClass = false;
        else if (rc === "/" && !inClass) { closed = true; j += 1; break; }
        j += 1;
      }
      if (closed) {
        while (j < len && /[a-z]/iu.test(source[j]!)) j += 1;
        out.push(" ");
        i = j;
        prevNonWs = "/";
        continue;
      }
    }
    out.push(ch);
    if (!/\s/u.test(ch)) prevNonWs = ch;
    else if (ch === "\n") prevNonWs = "\n";
    i += 1;
  }
  return out.join("");
}

function existsAsCodeSymbol(strippedContents: readonly string[], symbol: string): boolean {
  for (const content of strippedContents) {
    if (hasWholeWord(content, symbol)) return true;
  }
  return false;
}

const EXPORT_DECL_RE = /\bexport\s+(?:default\s+)?(?:abstract\s+)?(?:async\s+)?(?:function\*?|const|let|var|class|interface|type|enum)\s+([A-Za-z_$][\w$]*)/gu;
const EXPORT_LIST_RE = /\bexport\s*\{([^}]+)\}/gu;
const CJS_PROP_EXPORT_RE = /(?:^|[^\w$.])(?:module\.)?exports\.([A-Za-z_$][\w$]*)\s*=/gu;
const CJS_ASSIGN_IDENT_RE = /(?:^|[^\w$.])module\.exports\s*=\s*(?:(?:async\s+)?function\*?\s+|class\s+)?([A-Za-z_$][\w$]*)\b/gu;
const CJS_OBJECT_EXPORT_RE = /(?:^|[^\w$.])module\.exports\s*=\s*\{([^}]{1,2000})\}/gu;
const PY_TOPLEVEL_EXPORT_RE = /^(?:async\s+)?(?:def|class)\s+([A-Za-z][A-Za-z0-9_]*)\b/gmu;
const RUST_PUB_EXPORT_RE = /^\s*pub(?:\([^)\n]{1,40}\))?\s+(?:(?:async|unsafe|const)\s+){0,3}(?:fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_][A-Za-z0-9_]*)\b/gmu;
const GO_EXPORT_RE = /^func\s+(?:\([^)\n]{1,80}\)\s+)?([A-Z][A-Za-z0-9_]*)\b|^type\s+([A-Z][A-Za-z0-9_]*)\b/gmu;
const JVM_CS_PUBLIC_TYPE_RE = /^\s*public\s+(?:(?:static|final|abstract|sealed|partial|readonly|data|open)\s+){0,3}(?:class|interface|enum|record|struct|object)\s+([A-Za-z_][A-Za-z0-9_]*)\b/gmu;

function extractExportedSymbols(content: string): Set<string> {
  const exported = new Set<string>();
  const add = (name: string | undefined): void => {
    if (name && !KEYWORDS.has(name.toLowerCase()) && name !== "require") exported.add(name);
  };
  for (const m of content.matchAll(EXPORT_DECL_RE)) add(m[1]);
  for (const m of content.matchAll(EXPORT_LIST_RE)) {
    const body = m[1] ?? "";
    for (const part of body.split(",")) {
      const cleaned = part.replace(/\btype\s+/u, "").trim();
      const asMatch = /\bas\s+([A-Za-z_$][\w$]*)$/u.exec(cleaned);
      const name = asMatch ? asMatch[1] : /^([A-Za-z_$][\w$]*)$/u.exec(cleaned)?.[1];
      add(name);
    }
  }
  for (const m of content.matchAll(CJS_PROP_EXPORT_RE)) add(m[1]);
  for (const m of content.matchAll(CJS_ASSIGN_IDENT_RE)) add(m[1]);
  for (const m of content.matchAll(CJS_OBJECT_EXPORT_RE)) {
    const body = m[1] ?? "";
    for (const part of body.split(",")) {
      const cleaned = part.trim();
      const keyMatch = /^([A-Za-z_$][\w$]*)(?:\s*:|$)/u.exec(cleaned);
      add(keyMatch?.[1]);
    }
  }
  for (const m of content.matchAll(PY_TOPLEVEL_EXPORT_RE)) add(m[1]);
  for (const m of content.matchAll(RUST_PUB_EXPORT_RE)) add(m[1]);
  for (const m of content.matchAll(GO_EXPORT_RE)) add(m[1] ?? m[2]);
  for (const m of content.matchAll(JVM_CS_PUBLIC_TYPE_RE)) add(m[1]);
  return exported;
}

/**
 * Stricter identifier rule for prose claim symbols: camelCase / PascalCase with
 * an inner capital, or snake_case / UPPER_SNAKE_CASE containing `_`. Bare
 * single-word ALLCAPS acronyms (ANSI, REDACTED, HTML, JSON, UTF8) are excluded.
 */
function isClaimIdentifier(word: string): boolean {
  if (word.length < 4 || !/^[A-Za-z_$][\w$]*$/u.test(word) || KEYWORDS.has(word.toLowerCase())) return false;
  return /[A-Za-z0-9]_[A-Za-z0-9]/u.test(word) || /[a-z0-9][A-Z]/u.test(word);
}

const CLAUSE_CONTRAST_RE = /\b(?:but|however|whereas|while|instead(?!\s+of))\b/iu;
const PROHIBITION_CUE_RE = /\b(?:never|must\s+not|mustn't|do\s+not|don't|does\s+not|doesn't|did\s+not|didn't|should\s+not|shouldn't|cannot|can't|avoid(?:s|ing)?|forbid(?:s|ding|den)?|prohibit(?:s|ing|ed)?|disallow(?:s|ing|ed)?|ban(?:s|ning|ned)?|without|instead\s+of|rather\s+than)\b/iu;
const GENERIC_LOWERCASE_VAR_RE = /^[a-z][a-z0-9]*$/u;

function hasProhibitionCueInClause(excerpt: string, matchIndex: number): boolean {
  const before = excerpt.slice(0, matchIndex);
  const lastPunct = Math.max(
    before.lastIndexOf("."),
    before.lastIndexOf(";"),
    before.lastIndexOf(","),
    before.lastIndexOf("!"),
    before.lastIndexOf("?"),
    before.lastIndexOf("\n"),
  );
  const segment = lastPunct === -1 ? before : before.slice(lastPunct + 1);
  const contrastParts = segment.split(CLAUSE_CONTRAST_RE);
  const clause = contrastParts[contrastParts.length - 1] ?? "";
  return PROHIBITION_CUE_RE.test(clause);
}

/**
 * Rejects explicit function calls (`foo()`) or backticked specific identifiers
 * (`\`fooBar\``) in the claim that do not appear in any of the cited files.
 */
function findUnknownExplicitClaimSymbol(excerpt: string, contents: ReadonlyMap<string, string>): string | undefined {
  for (const match of excerpt.matchAll(CALL_SYMBOL_RE)) {
    if (hasProhibitionCueInClause(excerpt, match.index ?? 0)) continue;
    const raw = match[1]!;
    const dot = raw.indexOf(".");
    if (dot !== -1) {
      const base = raw.slice(0, dot);
      const member = raw.slice(dot + 1);
      if (KEYWORDS.has(base.toLowerCase()) || RUNTIME_GLOBALS.has(base)) continue;
      if (STD_METHODS.has(member) && !isClaimIdentifier(base) && GENERIC_LOWERCASE_VAR_RE.test(base)) continue;
      if (existsInAnyFile(contents, base) || (!STD_METHODS.has(member) && existsInAnyFile(contents, member))) continue;
      return `${raw}()`;
    }
    if (raw.length < 3 || KEYWORDS.has(raw.toLowerCase()) || RUNTIME_GLOBALS.has(raw) || STD_METHODS.has(raw)) continue;
    if (!existsInAnyFile(contents, raw)) return `${raw}()`;
  }
  for (const match of excerpt.matchAll(BACKTICK_IDENT_RE)) {
    const sym = match[1]!;
    if (!isClaimIdentifier(sym) || RUNTIME_GLOBALS.has(sym) || KEYWORDS.has(sym.toLowerCase())) continue;
    if (!existsInAnyFile(contents, sym)) return `\`${sym}\``;
  }
  return undefined;
}

/**
 * Captures up to MAX_CLAIM_SYMBOLS specific code symbols named in `excerpt`
 * that actually exist as code identifiers (outside strings/regexes/comments) in
 * the cited files at write time, so read-time standing fails closed as stale if
 * a named helper or API is later removed or renamed without triggering false-stale
 * on prose acronyms or string/regex fragments.
 */
export function extractClaimSymbols(excerpt: string, contents: ReadonlyMap<string, string>): string[] {
  const stripped = [...contents.values()].map(stripLiteralsAndComments);
  const out: string[] = [];
  const consider = (sym: string): void => {
    if (out.length >= MAX_CLAIM_SYMBOLS || sym.length > MAX_WITNESS_TOKEN_CHARS || out.includes(sym)) return;
    if (KEYWORDS.has(sym.toLowerCase()) || RUNTIME_GLOBALS.has(sym) || STD_METHODS.has(sym)) return;
    if (existsAsCodeSymbol(stripped, sym)) out.push(sym);
  };
  for (const match of excerpt.matchAll(CALL_SYMBOL_RE)) {
    const raw = match[1]!;
    const dot = raw.indexOf(".");
    if (dot !== -1) {
      const base = raw.slice(0, dot);
      const member = raw.slice(dot + 1);
      if (isClaimIdentifier(base)) consider(base);
      if (member.length >= 4 && !STD_METHODS.has(member)) consider(member);
    } else if (raw.length >= 4 && !STD_METHODS.has(raw)) {
      consider(raw);
    }
  }
  for (const match of excerpt.matchAll(BARE_IDENT_RE)) {
    const ident = match[1]!;
    if (isClaimIdentifier(ident)) consider(ident);
  }
  return out;
}

/**
 * Candidate witnesses in order: backticked/quoted literal, numeric/hex constant,
 * dotted/slashed path, bare identifier. Literals with whitespace never match, so
 * every witness is a plain substring of the file at read time.
 */
const WITNESS_RE =
  /`([^`\s]+)`|'([^'\s]+)'|"([^"\s]+)"|\b(0x[0-9A-Fa-f]+|\d{2,}(?:\.\d+)?)\b|(\.?[\w$-]+(?:[./][\w$-]+)+)|([A-Za-z_$][\w$]*)/gu;

/** camelCase / PascalCase with an inner capital, snake_case (4+ chars), or ALLCAPS (3+ chars). */
function isSpecificIdentifier(word: string): boolean {
  // Anchored to identifier characters: a dotted or slashed path is never an identifier.
  if (!/^[A-Za-z_$][\w$]*$/u.test(word) || KEYWORDS.has(word.toLowerCase())) return false;
  if (/^[A-Z][A-Z0-9]{2,}$/u.test(word)) return true;
  if (word.length < 4) return false;
  return /[A-Za-z0-9]_[A-Za-z0-9]/u.test(word) || /[a-z0-9][A-Z]/u.test(word);
}

/** Single-word exported identifier (length >= 3) present in the cited file's exports. */
function isExportedWitnessIdentifier(word: string, exportedSymbols?: ReadonlySet<string>): boolean {
  return exportedSymbols !== undefined
    && word.length >= 3
    && !KEYWORDS.has(word.toLowerCase())
    && exportedSymbols.has(word);
}

/** True for brittle local-variable standard method calls like `s.trim`, `names.filter`, `safeSchemes.has`. */
function isLocalStdMethodChain(pathToken: string): boolean {
  if (pathToken.includes("/")) return false;
  const parts = pathToken.split(".");
  if (parts.length !== 2) return false;
  const [base, member] = parts;
  return base !== undefined && member !== undefined && /^[a-z_$]/u.test(base) && STD_METHODS.has(member);
}

function witnessCandidates(text: string, exportedSymbols?: ReadonlySet<string>): string[] {
  const out: string[] = [];
  for (const match of text.matchAll(WITNESS_RE)) {
    const [, back, single, double, numeric, path, ident] = match;
    const literal = back ?? single ?? double;
    let token: string | undefined;
    if (literal !== undefined) {
      if (literal.length >= 3 && !KEYWORDS.has(literal.toLowerCase())) token = literal;
    } else if (numeric !== undefined) {
      token = numeric;
    } else if (path !== undefined) {
      if (isLocalStdMethodChain(path)) {
        const base = path.slice(0, path.indexOf("."));
        if (isSpecificIdentifier(base) || isExportedWitnessIdentifier(base, exportedSymbols)) {
          token = base;
        }
      } else if (path.length >= 4 && /[A-Za-z]/u.test(path)) {
        token = path;
      }
    } else if (ident !== undefined && (isSpecificIdentifier(ident) || isExportedWitnessIdentifier(ident, exportedSymbols))) {
      token = ident;
    }
    if (token !== undefined && token.length <= MAX_WITNESS_TOKEN_CHARS && !out.includes(token)) out.push(token);
  }
  return out;
}

/** 0..6 unique high-entropy tokens from a quote, preferring exported contract symbols when available. */
export function extractWitnessTokens(quoteText: string, exportedSymbols?: ReadonlySet<string>): string[] {
  const candidates = witnessCandidates(quoteText, exportedSymbols);
  if (exportedSymbols === undefined || exportedSymbols.size === 0 || candidates.length <= 1) {
    return candidates.slice(0, MAX_WITNESS_TOKENS);
  }
  const preferred: string[] = [];
  const rest: string[] = [];
  for (const token of candidates) {
    const isExported = exportedSymbols.has(token) || token.split(/[./]/u).some((part) => exportedSymbols.has(part));
    if (isExported) preferred.push(token);
    else rest.push(token);
  }
  return [...preferred, ...rest].slice(0, MAX_WITNESS_TOKENS);
}

/** A token plus its specific dotted/slashed parts, for claim-to-code overlap. */
function overlapKeys(token: string, exportedSymbols?: ReadonlySet<string>): string[] {
  const parts = token.split(/[./]/u).filter(
    (part) => isSpecificIdentifier(part) || isExportedWitnessIdentifier(part, exportedSymbols),
  );
  return [token, ...parts];
}

/** Case-insensitive match of `key` in `text`, bounded so it never matches inside a longer identifier. */
function mentions(text: string, key: string): boolean {
  const escaped = key.replace(/[.*+?^${}()|[\]\\/]/gu, "\\$&");
  return new RegExp(`(?<![\\w$])${escaped}(?![\\w$])`, "iu").test(text);
}

/** `run` or `POST`: a name that also reads as an ordinary word, unlike `Router` or `orderCount`. */
function readsAsPlainWord(sym: string): boolean {
  return !isClaimIdentifier(sym) && !/^[A-Z][a-z]/u.test(sym);
}

const PROSE_AFTER_KIND: ReadonlySet<string> = new Set([
  "argument", "arguments", "body", "call", "calls", "name", "names", "parameter", "parameters",
  "result", "results", "signature", "text", "time", "type", "types", "value", "values",
]);

/**
 * An export counts when the claim spells it exactly and marks a plain word as code:
 * `run` in backticks, `run(`, "run function", or "function run". The plural `run(s)` is not a call.
 */
function namesExport(text: string, sym: string): boolean {
  if (sym.length < 3 || KEYWORDS.has(sym.toLowerCase())) return false;
  const escaped = sym.replace(/\$/gu, "\\$&");
  const kind = "(?:function|method|helper|class|constant)";
  // "each function call" and "a class name" are prose about functions and classes.
  const afterKind = PROSE_AFTER_KIND.has(sym) ? "" : `|${kind}\\s+${escaped}(?![\\w$])`;
  const pattern = readsAsPlainWord(sym)
    ? `\`${escaped}\`|(?<![\\w$])(?:${escaped}(?:\\((?!e?s\\))|\\s+${kind}\\b)${afterKind})`
    : `(?<![\\w$])${escaped}(?![\\w$])`;
  return new RegExp(pattern, "u").test(text);
}

/** A quoted token that is only known as code because a cited file exports it follows the export rule. */
function namesWitness(text: string, key: string, exportedSymbols?: ReadonlySet<string>): boolean {
  return !isSpecificIdentifier(key) && isExportedWitnessIdentifier(key, exportedSymbols)
    ? namesExport(text, key)
    : mentions(text, key);
}

const SAFE_HINT_SYMBOL_RE = /^[A-Za-z_$][\w$]{2,47}$/u;
const SENSITIVE_HINT_WORD_RE = /(?:password|passwd|secret|token|credential|authorization|api[-_]?key|private[-_]?key|gh[pousr]_|github_pat_|glpat-|sk-|xox[baprs]-|AKIA|ASIA)/iu;

/**
 * G4: the claim names a witness token (or a specific part of one) from the
 * cited code, explicitly names a valid exported symbol of a cited file
 * (`exportedByFile.get(c.path)`), or names a cited file together with a
 * specific identifier. A file name alone is not enough: it lets generic
 * advice through.
 */
function claimIsSpecific(
  excerpt: string,
  citations: readonly CodeCitation[],
  exportedByFile?: ReadonlyMap<string, ReadonlySet<string>>,
  allExportedSymbols?: ReadonlySet<string>,
): boolean {
  const keys = new Set(citations.flatMap((c) => c.witnessTokens.flatMap((token) => overlapKeys(token, allExportedSymbols))));
  if ([...keys].some((key) => namesWitness(excerpt, key, allExportedSymbols))) return true;
  if (exportedByFile !== undefined) {
    for (const citation of citations) {
      const exported = exportedByFile.get(citation.path);
      if (exported === undefined) continue;
      for (const sym of exported) {
        if (namesExport(excerpt, sym)) return true;
      }
    }
  }
  const citedNames = new Set(citations.map((c) => basename(c.path).toLowerCase()));
  if (![...citedNames].some((name) => mentions(excerpt, name))) return false;
  return witnessCandidates(excerpt, allExportedSymbols).some(
    (token) => !citedNames.has(token.toLowerCase())
      && (isSpecificIdentifier(token)
        || (isExportedWitnessIdentifier(token, allExportedSymbols) && namesExport(excerpt, token))),
  );
}

/** Collect up to 3 safe, redacted identifier hints (plain words in backticks, as G4 wants them), prioritizing witnessTokens from the rule's own quotes before other file exports. */
function collectSafeSpecificityHints(
  citations: readonly CodeCitation[],
  exportedByFile: ReadonlyMap<string, ReadonlySet<string>>,
  allExportedSymbols: ReadonlySet<string>,
): string[] {
  const out: string[] = [];
  const consider = (raw: string): void => {
    const hint = readsAsPlainWord(raw) ? `\`${raw}\`` : raw;
    if (out.length >= 3 || out.includes(hint)) return;
    if (!SAFE_HINT_SYMBOL_RE.test(raw)) return;
    if (KEYWORDS.has(raw.toLowerCase()) || RUNTIME_GLOBALS.has(raw) || STD_METHODS.has(raw)) return;
    if (SENSITIVE_HINT_WORD_RE.test(raw)) return;
    if (redactSecretsAtBoundary(raw) !== raw) return;
    out.push(hint);
  };
  for (const citation of citations) {
    for (const token of citation.witnessTokens) {
      for (const key of overlapKeys(token, allExportedSymbols)) consider(key);
    }
  }
  for (const citation of citations) {
    const exported = exportedByFile.get(citation.path);
    if (exported !== undefined) {
      for (const sym of exported) consider(sym);
    }
  }
  return out;
}

function isPlainLineCommentQuote(text: string): boolean {
  const nonEmpty = text
    .split(/\r?\n/u)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  return nonEmpty.length > 0 && nonEmpty.every((line) => line.startsWith("//"));
}

function reject(
  code: RuleGateRejectCode,
  reason: string,
  diagnostics?: RuleGateRejectDiagnostics,
): RuleGateResult {
  return {
    ok: false,
    code,
    reason,
    ...(diagnostics?.existingId === undefined ? {} : { existingId: diagnostics.existingId }),
    ...(diagnostics?.fileIndex === undefined ? {} : { fileIndex: diagnostics.fileIndex }),
    ...(diagnostics?.quoteIndex === undefined ? {} : { quoteIndex: diagnostics.quoteIndex }),
    ...(diagnostics?.quoteIssue === undefined ? {} : { quoteIssue: diagnostics.quoteIssue }),
    ...(diagnostics?.claimBytes === undefined ? {} : { claimBytes: diagnostics.claimBytes }),
    ...(diagnostics?.quoteBytes === undefined ? {} : { quoteBytes: diagnostics.quoteBytes }),
    ...(diagnostics?.unknownSymbol === undefined ? {} : { unknownSymbol: diagnostics.unknownSymbol }),
    ...(diagnostics?.matchedQuantifier === undefined ? {} : { matchedQuantifier: diagnostics.matchedQuantifier }),
    ...(diagnostics?.specificityTarget === undefined ? {} : { specificityTarget: diagnostics.specificityTarget }),
    ...(diagnostics?.quoteCommentOnly === undefined ? {} : { quoteCommentOnly: diagnostics.quoteCommentOnly }),
    ...(diagnostics?.suggestedSymbols === undefined || diagnostics.suggestedSymbols.length === 0
      ? {}
      : { suggestedSymbols: diagnostics.suggestedSymbols }),
  };
}

/**
 * True when a quote contains a real secret or forbidden control characters.
 * Literal already-redacted placeholders like `"[REDACTED]"` (common in redaction
 * tests such as `API_KEY: "[REDACTED]"`) are neutralized before running the
 * boundary redactor so they do not false-positive as live credentials.
 */
const REDACTED_ASSIGNMENT_RE = /\b[A-Za-z_$][\w$]*\s*[:=]\s*(['"`])(?:\[REDACTED\]|<REDACTED>)\1/giu;
const FORBIDDEN_QUOTE_CONTROL_RE = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/u;

function quoteContainsSecret(text: string): boolean {
  if (FORBIDDEN_QUOTE_CONTROL_RE.test(text)) return true;
  const probe = text.replace(REDACTED_ASSIGNMENT_RE, "placeholder: \"ok\"");
  return redactSecretsAtBoundary(probe) !== probe;
}

function bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

function normalizeRepoPath(raw: unknown): string | undefined {
  if (!isSafeRepoRelativePath(raw)) return undefined;
  const normalized = posix.normalize(raw.replace(/\\/gu, "/")).replace(/\/$/u, "");
  if (normalized === "" || normalized === "." || normalized.startsWith("../") || normalized.startsWith("/")) return undefined;
  return normalized;
}

function inside(root: string, target: string): boolean {
  const rel = relative(root, target);
  return rel.length > 0 && !rel.startsWith("..") && !isAbsolute(rel);
}

type FileRead = { ok: true; content: string } | { ok: false; code: RuleGateRejectCode; reason: string };

/** No-follow read of one repo file, contained in the real cwd, at most MAX_ANCHOR_HASH_BYTES. */
function readRepoFile(root: string, relPath: string): FileRead {
  const target = resolve(root, relPath);
  if (!inside(root, target)) return { ok: false, code: "unsafe_path", reason: `${relPath} resolves outside the repository` };
  let pre;
  try {
    pre = lstatSync(target, { bigint: true });
  } catch {
    return { ok: false, code: "invalid_files", reason: `${relPath} does not exist` };
  }
  if (pre.isSymbolicLink()) return { ok: false, code: "unsafe_path", reason: `${relPath} is a symbolic link` };
  let real: string;
  try {
    real = realpathSync(target);
  } catch {
    return { ok: false, code: "invalid_files", reason: `${relPath} cannot be resolved` };
  }
  if (!inside(root, real)) return { ok: false, code: "unsafe_path", reason: `${relPath} resolves outside the repository` };
  if (!regularDescriptorSafe(pre)) return { ok: false, code: "invalid_files", reason: `${relPath} is not a regular file` };
  if (pre.size > BigInt(MAX_ANCHOR_HASH_BYTES)) {
    return { ok: false, code: "file_too_large", reason: `${relPath} exceeds ${MAX_ANCHOR_HASH_BYTES} bytes` };
  }
  let fd: number;
  try {
    fd = openSync(target, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
  } catch {
    return { ok: false, code: "unsafe_path", reason: `${relPath} cannot be opened safely` };
  }
  try {
    const opened = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(pre, opened)) {
      return { ok: false, code: "unsafe_path", reason: `${relPath} changed while it was opened` };
    }
    if (opened.size > BigInt(MAX_ANCHOR_HASH_BYTES)) {
      return { ok: false, code: "file_too_large", reason: `${relPath} exceeds ${MAX_ANCHOR_HASH_BYTES} bytes` };
    }
    // One byte past the stated size detects growth during the read.
    const buf = Buffer.alloc(Number(opened.size) + 1);
    let offset = 0;
    while (offset < buf.byteLength) {
      const read = readSync(fd, buf, offset, buf.byteLength - offset, null);
      if (read <= 0) break;
      offset += read;
    }
    if (BigInt(offset) !== opened.size) return { ok: false, code: "unsafe_path", reason: `${relPath} changed during the read` };
    return { ok: true, content: buf.subarray(0, offset).toString("utf8") };
  } finally {
    closeSync(fd);
  }
}

const LINE_NUMBER_PREFIX_PATTERNS = [
  /^\s*\d+:/u,
  /^\s*\d+\s*\|/u,
  /^\s*\d+\t/u,
] as const;

function stripConsistentLineNumberPrefixes(quote: string): string | undefined {
  const lines = quote.split(/\r?\n/u);
  const nonEmpty = lines.filter((line) => line.trim().length > 0);
  if (nonEmpty.length === 0) return undefined;
  for (const pattern of LINE_NUMBER_PREFIX_PATTERNS) {
    if (nonEmpty.every((line) => pattern.test(line))) {
      return lines.map((line) => (line.trim().length > 0 ? line.replace(pattern, "") : "")).join("\n");
    }
  }
  return undefined;
}

function findCollapsedNeedle(collapsed: string, needle: string): number {
  let at = collapsed.indexOf(needle);
  if (at === -1 && (needle.includes("\"") || needle.includes("'"))) {
    const foldQuotes = (s: string): string => s.replace(/'/gu, "\"");
    at = foldQuotes(collapsed).indexOf(foldQuotes(needle));
  }
  return at;
}

/**
 * Whitespace-collapsed literal search. Returns the 1-indexed line span and
 * matched source slice of the first match in the original content, or undefined
 * when absent. Falls back to quote-delimiter (`'` <-> `"`) normalization and
 * once to stripping consistent leading line-number prefixes (`42:`, `42 |`,
 * `42\t`) when an exact match misses, always hashing the matched file bytes
 * rather than caller text.
 */
function locateQuote(content: string, quote: string): { lineStart: number; lineEnd: number; matchedText: string } | "ambiguous" | undefined {
  let needle = quote.replace(/\s+/gu, " ").trim();
  if (needle.length === 0) return undefined;
  let collapsed = "";
  const origin: number[] = [];
  for (let i = 0; i < content.length; i += 1) {
    if (/\s/u.test(content[i]!)) {
      if (collapsed.endsWith(" ")) continue;
      collapsed += " ";
    } else {
      collapsed += content[i];
    }
    origin.push(i);
  }
  let at = findCollapsedNeedle(collapsed, needle);
  if (at === -1) {
    const stripped = stripConsistentLineNumberPrefixes(quote);
    if (stripped !== undefined) {
      const strippedNeedle = stripped.replace(/\s+/gu, " ").trim();
      if (strippedNeedle.length > 0 && bytes(strippedNeedle) >= QUOTE_MIN_BYTES) {
        at = findCollapsedNeedle(collapsed, strippedNeedle);
        if (at !== -1) needle = strippedNeedle;
      }
    }
  }
  if (at === -1) return undefined;
  if (findCollapsedNeedle(collapsed.slice(at + 1), needle) !== -1) return "ambiguous";
  const start = origin[at]!;
  const end = origin[at + needle.length - 1]!;
  const lineOf = (index: number): number => content.slice(0, index).split("\n").length;
  return { lineStart: lineOf(start), lineEnd: lineOf(end), matchedText: content.slice(start, end + 1) };
}

function recordFiles(record: { files?: string[]; anchors?: RationaleFileAnchor[]; citations?: CodeCitation[] }): string[] {
  return [
    ...(record.files ?? []),
    ...(record.anchors ?? []).map((a) => a.path),
    ...(record.citations ?? []).map((c) => c.path),
  ].flatMap((path) => normalizeRepoPath(path) ?? []);
}

/** Bounds and shape (G2) for files and quotes; returns normalized values or a rejection. */
function checkShape(
  input: ProposalInput,
): { files: string[]; quotes: ProposalQuoteInput[] } | RuleGateResult {
  if (!Array.isArray(input.files) || input.files.length === 0) return reject("invalid_files", "at least one file is required");
  const files: string[] = [];
  for (let fi = 0; fi < input.files.length; fi += 1) {
    const path = normalizeRepoPath(input.files[fi]);
    if (path === undefined) return reject("invalid_files", `file #${fi + 1} must be a safe repo-relative path`, { fileIndex: fi + 1 });
    if (!files.includes(path)) files.push(path);
  }
  if (files.length > MAX_FILES) return reject("invalid_files", `at most ${MAX_FILES} files are allowed`);

  if (!Array.isArray(input.quotes) || input.quotes.length === 0 || input.quotes.length > MAX_QUOTES) {
    return reject("invalid_quotes", `between 1 and ${MAX_QUOTES} quotes are required`);
  }
  const quotes: ProposalQuoteInput[] = [];
  for (let qi = 0; qi < input.quotes.length; qi += 1) {
    const quote = input.quotes[qi];
    const path = normalizeRepoPath(quote?.path);
    if (path === undefined || !files.includes(path)) {
      return reject("invalid_quotes", "each quote must name one of the files", { quoteIndex: qi + 1, quoteIssue: "path_not_in_files" });
    }
    if (typeof quote.text !== "string") {
      return reject("invalid_quotes", "quote text must be a string", { quoteIndex: qi + 1, quoteIssue: "invalid_text" });
    }
    const size = bytes(quote.text.replace(/\s+/gu, " ").trim());
    if (size < QUOTE_MIN_BYTES || size > QUOTE_MAX_BYTES) {
      return reject("invalid_quotes", `quote #${qi + 1} text must be ${QUOTE_MIN_BYTES} to ${QUOTE_MAX_BYTES} bytes, got ${size}`, {
        quoteIndex: qi + 1,
        quoteBytes: size,
        quoteIssue: "bounds",
      });
    }
    if ((quote.digest !== undefined && (typeof quote.digest !== "string" || !/^[0-9a-f]{32}$/.test(quote.digest))) ||
        (quote.lineStart !== undefined && (!Number.isSafeInteger(quote.lineStart) || quote.lineStart < 1))) {
      return reject("invalid_quotes", "invalid quote hints", {quoteIndex:qi+1});
    }
    quotes.push({ path, text: quote.text, digest:quote.digest });
  }
  return { files, quotes };
}

/** G5: an active, non-stale rationale on a shared file whose excerpt is nearly the same. */
function findDuplicate(
  excerpt: string,
  files: readonly string[],
  ctx: RuleGateContext,
  supersedes?: string,
): string | undefined {
  const lifecycle = foldRationaleLifecycle(ctx.records);
  const cache = new Map<string, CachedFileRead>();
  const mine = tokens(excerpt);
  for (const record of ctx.records) {
    if (record.kind !== "rationale" || isLifecycleRationaleSource(record.source)) continue;
    if (supersedes !== undefined && record.id === supersedes) continue;
    if (!sameCwd(record.cwd, ctx.cwd, process.platform)) continue;
    if (!recordFiles(record).some((path) => files.includes(path))) continue;
    if (similarity(mine, tokens(record.excerpt)) < DEDUP_JACCARD_THRESHOLD) continue;
    // hidden = retired, promoted, or stale.
    if (evaluateRationaleStanding(record, lifecycle, ctx.cwd, cache).hidden) continue;
    return record.id;
  }
  return undefined;
}

/**
 * Deterministic seven-gate check of an agent's rule proposal. Quote text is
 * verified against the file and then discarded: only pointers are returned.
 */
export function validateRuleProposal(input: ProposalInput, ctx: RuleGateContext): RuleGateResult {
  // G1: privacy. A quote that redaction would change is refused, never stored redacted.
  if (typeof input.claim !== "string") return reject("invalid_claim_bounds", "claim must be a string");
  if (Array.isArray(input.quotes)) {
    for (let qi = 0; qi < input.quotes.length; qi += 1) {
      const quote = input.quotes[qi];
      if (typeof quote?.text === "string" && quoteContainsSecret(quote.text)) {
        return reject("secret_in_quote", `quote #${qi + 1} contains a secret or hidden control characters`, { quoteIndex: qi + 1 });
      }
    }
  }
  const excerpt = sanitizeTestimony(input.claim).trim();

  // G2: bounds, checked after redaction; never truncated.
  const claimBytes = bytes(excerpt);
  if (claimBytes < CLAIM_MIN_BYTES || claimBytes > CLAIM_MAX_BYTES) {
    return reject("invalid_claim_bounds", `claim must be ${CLAIM_MIN_BYTES} to ${CLAIM_MAX_BYTES} bytes, got ${claimBytes}`, { claimBytes });
  }
  const shape = checkShape(input);
  if ("ok" in shape) return shape;
  const { files, quotes } = shape;
  if (input.supersedes !== undefined && (typeof input.supersedes !== "string" || !SAFE_ID_PATTERN.test(input.supersedes))) {
    return reject("invalid_supersedes", "supersedes must be a record id");
  }

  // G3: verbatim verification, then pointer storage only.
  let root: string;
  try {
    root = realpathSync(ctx.cwd);
  } catch {
    return reject("unsafe_path", "the working directory cannot be resolved");
  }
  const contents = new Map<string, string>();
  for (let fi = 0; fi < files.length; fi += 1) {
    const path = files[fi]!;
    const read = readRepoFile(root, path);
    if (!read.ok) return reject(read.code, read.reason, { fileIndex: fi + 1 });
    contents.set(path, read.content);
  }
  const exportedByFile = new Map<string, Set<string>>();
  const allExportedSymbols = new Set<string>();
  for (const [path, content] of contents) {
    const exported = extractExportedSymbols(content);
    exportedByFile.set(path, exported);
    for (const sym of exported) allExportedSymbols.add(sym);
  }
  const citations: CodeCitation[] = [];
  for (let qi = 0; qi < quotes.length; qi += 1) {
    const quote = quotes[qi]!;
    const span = locateQuote(contents.get(quote.path)!, quote.text);
    if (span === undefined) return reject("quote_not_found", `quote #${qi + 1} not found verbatim in ${quote.path}`, { quoteIndex: qi + 1 });
    if (span === "ambiguous") {
      return reject("quote_not_found", `quote #${qi + 1} appears more than once in ${quote.path}`, { quoteIndex: qi + 1, quoteIssue: "ambiguous" });
    }
    if (quote.digest !== undefined && quote.digest !== explainContentHash(span.matchedText)) {
      return reject("quote_not_found","snippet digest mismatch",{quoteIndex:qi+1});
    }
    if (quoteContainsSecret(span.matchedText)) return reject("secret_in_quote", `quote #${qi + 1} contains a secret`, { quoteIndex: qi + 1 });
    const witnessTokens = extractWitnessTokens(span.matchedText, exportedByFile.get(quote.path));
    if (witnessTokens.some((token) => token.includes("[redacted"))) {
      return reject("secret_in_quote", `quote #${qi + 1} contains a secret`, { quoteIndex: qi + 1 });
    }
    if (witnessTokens.length === 0) {
      const quoteCommentOnly = isPlainLineCommentQuote(span.matchedText);
      return reject(
        "low_specificity",
        quoteCommentOnly
          ? `quote #${qi + 1} in ${quote.path} is a plain line comment; cite a code line with an identifier or symbol`
          : `quote #${qi + 1} in ${quote.path} names no specific identifier or constant`,
        {
          quoteIndex: qi + 1,
          specificityTarget: "quote",
          ...(quoteCommentOnly ? { quoteCommentOnly: true } : {}),
        },
      );
    }
    const predicate = extractPredicateSignature(span.matchedText);
    citations.push({
      path: quote.path,
      lineStart: span.lineStart,
      lineEnd: span.lineEnd,
      snippetHash: explainContentHash(span.matchedText),
      witnessTokens,
      ...(predicate === undefined ? {} : { predicate }),
    });
  }

  // G4: the claim must name something the cited code actually contains
  // (a citation witness token, an exported symbol of a cited file, or a
  // cited filename + specific identifier), and explicit code symbols named
  // in the claim must exist in the cited files.
  if (!claimIsSpecific(excerpt, citations, exportedByFile, allExportedSymbols)) {
    const suggestedSymbols = collectSafeSpecificityHints(citations, exportedByFile, allExportedSymbols);
    return reject("low_specificity", "claim names no identifier, constant, or cited file from the quoted code", {
      specificityTarget: "claim",
      ...(suggestedSymbols.length > 0 ? { suggestedSymbols } : {}),
    });
  }
  const unknownSymbol = findUnknownExplicitClaimSymbol(excerpt, contents);
  if (unknownSymbol !== undefined) {
    return reject("unknown_claim_symbol", `claim names code symbol ${unknownSymbol} not found in the cited files`, {
      unknownSymbol,
    });
  }

  // G5: deduplication against active rationales on the same files.
  const existingId = findDuplicate(excerpt, files, ctx, input.supersedes);
  if (existingId !== undefined) return reject("duplicate", `an active rationale already says this (${existingId})`, { existingId });

  // G6: per-cwd rate cap on agent proposals.
  const windowMs = ctx.capWindowMs ?? DEFAULT_CAP_WINDOW_MS;
  const maxInWindow = ctx.maxInWindow ?? DEFAULT_MAX_IN_WINDOW;
  const recent = ctx.records.filter((r) =>
    r.kind === "rationale" && r.source === "propose" && sameCwd(r.cwd, ctx.cwd, process.platform) && ctx.now - r.ts < windowMs,
  ).length;
  if (recent >= maxInWindow) return reject("rate_limited", `${recent} proposals in this repository within the window`);

  // G7: closed-world claims without a test-file citation stay candidate-tier
  // with `exclusiveWarning: true` instead of hard-rejecting, preserving tier
  // differentiation (test-anchored vs candidate) while avoiding retry churn.
  const matchedQuantifier = findExclusiveQuantifier(excerpt);
  const exclusiveWarning = matchedQuantifier !== undefined && !citations.some((c) => isTestFilePath(c.path));

  // Prefer source/contract files when binding claimSymbols so deleting or renaming
  // a secondary test file never stales an intact production contract.
  const sourceContents = new Map<string, string>();
  for (const [path, content] of contents) {
    if (!isTestFilePath(path)) sourceContents.set(path, content);
  }
  const claimSymbols = extractClaimSymbols(excerpt, sourceContents.size > 0 ? sourceContents : contents);

  return {
    ok: true,
    excerpt,
    files,
    anchors: captureFileAnchors(ctx.cwd, files) ?? [],
    citations,
    ...(claimSymbols.length === 0 ? {} : { claimSymbols }),
    ...(input.supersedes === undefined ? {} : { proposedSupersedes: input.supersedes }),
    ...(exclusiveWarning ? { exclusiveWarning: true as const } : {}),
  };
}
