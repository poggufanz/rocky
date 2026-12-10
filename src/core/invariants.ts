import { createHash } from "node:crypto";
import { realpathSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";
import { evaluateInvariantWitnessDrift, readSafePrefix, type CachedFileRead, type RationaleStanding } from "./anchor-status.js";
import type { RationaleRecord } from "./memory-read.js";

export interface InvariantNote {
  id?: string;
  invariant: string;
  guardedBy: string[];
  why?: string;
  witness?: string[];
  promotedFrom?: string;
  since?: string;
}

/** Read cap for `.rocky/invariants.md`; a larger file is not read at all. */
export const MAX_INVARIANTS_BYTES = 128 * 1024;
const INVARIANTS_REL_PATH = ".rocky/invariants.md";

export interface InvariantParseResult {
  notes: InvariantNote[];
  errors: string[];
}

/** Maximum accepted glob pattern length to bound matcher state and regex compilation. */
export const MAX_GLOB_PATTERN_LENGTH = 512;

const REGEX_SPECIALS = new Set(["\\", "^", "$", ".", "|", "+", "(", ")", "[", "]", "{", "}"]);
const SLASH_CODE = 47; // "/"

const STATE_ACCEPT = 0;
const STATE_LITERAL = 1;
const STATE_ANY_NON_SLASH = 2;
const STATE_STAR = 3;
const STATE_GLOBSTAR = 4;
const STATE_GLOBSTAR_SLASH_START = 5;
const STATE_GLOBSTAR_SLASH_SEGMENT = 6;

type NfaStateKind =
  | typeof STATE_ACCEPT
  | typeof STATE_LITERAL
  | typeof STATE_ANY_NON_SLASH
  | typeof STATE_STAR
  | typeof STATE_GLOBSTAR
  | typeof STATE_GLOBSTAR_SLASH_START
  | typeof STATE_GLOBSTAR_SLASH_SEGMENT;

interface NfaState {
  kind: NfaStateKind;
  charCode: number;
  epsilon: number;
}

type GlobToken =
  | { kind: "globstarSlash" }
  | { kind: "globstar" }
  | { kind: "star" }
  | { kind: "anyNonSlash" }
  | { kind: "literal"; char: string; charCode: number };

function normalizeGlobInput(value: string): string {
  return value.replace(/\\/g, "/").replace(/^\.\//, "");
}

function pushCollapsedToken(tokens: GlobToken[], next: GlobToken): void {
  const prev = tokens[tokens.length - 1];
  if (prev !== undefined) {
    if (next.kind === "globstarSlash" && prev.kind === "globstarSlash") return;
    if (next.kind === "star" && prev.kind === "star") return;
    if (
      prev.kind === "globstar" &&
      (next.kind === "globstar" || next.kind === "star" || next.kind === "globstarSlash")
    ) {
      return;
    }
    if (
      next.kind === "globstar" &&
      (prev.kind === "star" || prev.kind === "globstarSlash")
    ) {
      tokens[tokens.length - 1] = next;
      return;
    }
  }
  tokens.push(next);
}

function tokenizeGlob(pattern: string): GlobToken[] {
  const normalized = normalizeGlobInput(pattern);
  const tokens: GlobToken[] = [];
  for (let index = 0; index < normalized.length; index += 1) {
    const char = normalized[index];
    if (char === "*") {
      if (normalized[index + 1] === "*") {
        const followedBySlash = normalized[index + 2] === "/";
        pushCollapsedToken(tokens, { kind: followedBySlash ? "globstarSlash" : "globstar" });
        index += followedBySlash ? 2 : 1;
      } else {
        pushCollapsedToken(tokens, { kind: "star" });
      }
    } else if (char === "?") {
      tokens.push({ kind: "anyNonSlash" });
    } else {
      tokens.push({ kind: "literal", char, charCode: normalized.charCodeAt(index) });
    }
  }
  return tokens;
}

function buildGlobNfa(tokens: readonly GlobToken[]): NfaState[] {
  const states: NfaState[] = [];
  for (const token of tokens) {
    const idx = states.length;
    switch (token.kind) {
      case "literal":
        states.push({ kind: STATE_LITERAL, charCode: token.charCode, epsilon: -1 });
        break;
      case "anyNonSlash":
        states.push({ kind: STATE_ANY_NON_SLASH, charCode: -1, epsilon: -1 });
        break;
      case "star":
        states.push({ kind: STATE_STAR, charCode: -1, epsilon: idx + 1 });
        break;
      case "globstar":
        states.push({ kind: STATE_GLOBSTAR, charCode: -1, epsilon: idx + 1 });
        break;
      case "globstarSlash":
        states.push({ kind: STATE_GLOBSTAR_SLASH_START, charCode: -1, epsilon: idx + 2 });
        states.push({ kind: STATE_GLOBSTAR_SLASH_SEGMENT, charCode: -1, epsilon: -1 });
        break;
    }
  }
  states.push({ kind: STATE_ACCEPT, charCode: -1, epsilon: -1 });
  return states;
}

function runGlobNfa(states: readonly NfaState[], path: string): boolean {
  const stateCount = states.length;
  const acceptState = stateCount - 1;
  const visited = new Int32Array(stateCount);
  let gen = 1;
  let current: number[] = [];
  let next: number[] = [];

  const addWithEpsilon = (target: number[], stateIdx: number): void => {
    let q = stateIdx;
    while (q !== -1 && visited[q] !== gen) {
      visited[q] = gen;
      target.push(q);
      q = states[q].epsilon;
    }
  };

  addWithEpsilon(current, 0);

  for (let i = 0; i < path.length; i += 1) {
    const code = path.charCodeAt(i);
    gen += 1;
    next.length = 0;

    for (let j = 0; j < current.length; j += 1) {
      const s = current[j];
      const state = states[s];
      switch (state.kind) {
        case STATE_LITERAL:
          if (code === state.charCode) addWithEpsilon(next, s + 1);
          break;
        case STATE_ANY_NON_SLASH:
          if (code !== SLASH_CODE) addWithEpsilon(next, s + 1);
          break;
        case STATE_STAR:
          if (code !== SLASH_CODE) addWithEpsilon(next, s);
          break;
        case STATE_GLOBSTAR:
          addWithEpsilon(next, s);
          break;
        case STATE_GLOBSTAR_SLASH_START:
          if (code !== SLASH_CODE) addWithEpsilon(next, s + 1);
          break;
        case STATE_GLOBSTAR_SLASH_SEGMENT:
          if (code === SLASH_CODE) addWithEpsilon(next, s - 1);
          else addWithEpsilon(next, s);
          break;
        case STATE_ACCEPT:
          break;
      }
    }

    if (next.length === 0) return false;
    const swap = current;
    current = next;
    next = swap;
  }

  for (let j = 0; j < current.length; j += 1) {
    if (current[j] === acceptState) return true;
  }
  return false;
}

/**
 * Deliberately minimal glob semantics: case-sensitive; `*` and `?` never
 * cross `/` and match leading dots; `**` followed by `/` is zero-or-more
 * segments; a mid-segment `**` (e.g. `a**b`) widens to `.*`; no braces.
 */
export function globToRegExp(pattern: string): RegExp {
  if (pattern.length > MAX_GLOB_PATTERN_LENGTH) {
    throw new RangeError(`Glob pattern exceeds maximum length of ${MAX_GLOB_PATTERN_LENGTH} characters.`);
  }
  const tokens = tokenizeGlob(pattern);
  let source = "^";
  for (const token of tokens) {
    switch (token.kind) {
      case "globstarSlash":
        source += "(?:[^/]+/)*";
        break;
      case "globstar":
        source += ".*";
        break;
      case "star":
        source += "[^/]*";
        break;
      case "anyNonSlash":
        source += "[^/]";
        break;
      case "literal":
        source += REGEX_SPECIALS.has(token.char) ? `\\${token.char}` : token.char;
        break;
    }
  }
  return new RegExp(`${source}$`);
}

export function matchesGlob(pattern: string, relativePath: string): boolean {
  if (pattern.length > MAX_GLOB_PATTERN_LENGTH) return false;
  const path = normalizeGlobInput(relativePath);
  const tokens = tokenizeGlob(pattern);
  return runGlobNfa(buildGlobNfa(tokens), path);
}

function splitList(value: string): string[] {
  return value.split(",").map((part) => part.trim()).filter((part) => part.length > 0);
}

export function parseInvariants(text: string): InvariantParseResult {
  const notes: InvariantNote[] = [];
  const errors: string[] = [];
  let current: InvariantNote | undefined;
  const flush = (): void => {
    if (current === undefined) return;
    if (current.invariant.length > 0 && current.guardedBy.length > 0) {
      notes.push({
        ...(current.id === undefined ? {} : { id: current.id }),
        invariant: current.invariant,
        guardedBy: current.guardedBy,
        ...(current.why === undefined ? {} : { why: current.why }),
        ...(current.witness === undefined ? {} : { witness: current.witness }),
        ...(current.promotedFrom === undefined ? {} : { promotedFrom: current.promotedFrom }),
        ...(current.since === undefined ? {} : { since: current.since }),
      });
    } else {
      errors.push(`block "${current.invariant.length === 0 ? "(empty)" : current.invariant}" is missing ${current.guardedBy.length === 0 ? 'a "Guarded by" line' : 'an "Invariant" line'}`);
    }
    current = undefined;
  };
  // Id/Witness/Promoted-from/Since may come before the Invariant line of their
  // blank-line-separated block: held here until that line, dropped at a blank line.
  let pending: Partial<InvariantNote> = {};
  let blankSinceInvariant = false;
  for (const rawLine of text.split("\n")) {
    const line = rawLine.trim();
    if (line.length === 0) {
      pending = {};
      blankSinceInvariant = true;
      continue;
    }
    const invariantMatch = /^Invariant:\s*(.*)$/.exec(line);
    if (invariantMatch !== null) {
      flush();
      current = { ...pending, invariant: invariantMatch[1].trim(), guardedBy: [] };
      pending = {};
      blankSinceInvariant = false;
      continue;
    }
    const metadataTarget = current !== undefined && !blankSinceInvariant ? current : pending;
    const witnessMatch = /^Witness:\s*(.*)$/.exec(line);
    if (witnessMatch !== null) {
      metadataTarget.witness = [...(metadataTarget.witness ?? []), ...splitList(witnessMatch[1])];
      continue;
    }
    const metadataMatch = /^(Id|Promoted-from|Since):\s*(.+)$/.exec(line);
    if (metadataMatch !== null) {
      const value = metadataMatch[2].trim();
      if (metadataMatch[1] === "Id") metadataTarget.id = value;
      else if (metadataMatch[1] === "Promoted-from") metadataTarget.promotedFrom = value;
      else metadataTarget.since = value;
      continue;
    }
    if (current === undefined) continue;
    const guardedMatch = /^Guarded by:\s*(.*)$/.exec(line);
    if (guardedMatch !== null) {
      current.guardedBy.push(...splitList(guardedMatch[1]));
      continue;
    }
    const whyMatch = /^Why:\s*(.+)$/.exec(line);
    if (whyMatch !== null) {
      current.why = whyMatch[1].trim();
      continue;
    }
    // Tolerant parser: unknown lines inside and around blocks are ignored.
  }
  flush();
  return { notes, errors };
}

export type PromotableNote = Required<Pick<InvariantNote, "id" | "invariant" | "guardedBy">> & Partial<InvariantNote>;

/** One line of block text: any whitespace run, newlines included, becomes one space. */
function oneLine(value: string): string {
  return value.replace(/\s+/gu, " ").trim();
}

/** List items for a comma-joined line: an item holding a comma cannot round-trip, so it is dropped. */
function listItems(values: readonly string[]): string[] {
  return values.map(oneLine).filter((value) => value.length > 0 && !value.includes(","));
}

/** The 32-hex content hash a promote tombstone stores for the block it wrote. */
export function invariantBlockHash(block: string): string {
  return createHash("sha256").update(block, "utf8").digest("hex").slice(0, 32);
}

/** Canonical text of one invariant block, without a trailing newline; parses back with `parseInvariants`. */
export function formatInvariantBlock(note: PromotableNote): string {
  const lines = [`Id: ${oneLine(note.id)}`, `Invariant: ${oneLine(note.invariant)}`, `Guarded by: ${listItems(note.guardedBy).join(", ")}`];
  if (note.why !== undefined) lines.push(`Why: ${oneLine(note.why)}`);
  const witness = listItems(note.witness ?? []);
  if (witness.length > 0) lines.push(`Witness: ${witness.join(", ")}`);
  if (note.promotedFrom !== undefined) lines.push(`Promoted-from: ${oneLine(note.promotedFrom)}`);
  if (note.since !== undefined) lines.push(`Since: ${oneLine(note.since)}`);
  return lines.join("\n");
}

function blockId(chunk: string): string | undefined {
  return /^[ \t]*Id:[ \t]*(\S.*)$/mu.exec(chunk)?.[1].trim();
}

/**
 * `existingText` with `note`'s block inserted, or replacing the block with the
 * same `Id:`. Blank-line-separated chunks without an `Id:` (headings, legacy
 * blocks) keep their order at the top; `Id:` blocks follow, sorted by code-unit
 * order of the id so concurrent promotions touch distinct, stable positions.
 * Pure: the caller reads and writes the file.
 */
export function upsertInvariantMarkdown(existingText: string, note: PromotableNote): { text: string; block: string; hash: string } {
  const block = formatInvariantBlock(note);
  const legacy: string[] = [];
  const keyed = new Map<string, string>();
  for (const raw of existingText.replace(/\r\n/gu, "\n").split(/\n[ \t]*\n/u)) {
    const chunk = raw.replace(/^\n+|\s+$/gu, "");
    if (chunk.trim().length === 0) continue;
    const id = blockId(chunk);
    if (id === undefined) legacy.push(chunk);
    else keyed.set(id, chunk);
  }
  keyed.set(oneLine(note.id), block);
  const sorted = [...keyed.keys()].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)).map((id) => keyed.get(id)!);
  return { text: `${[...legacy, ...sorted].join("\n\n")}\n`, block, hash: invariantBlockHash(block) };
}

/**
 * Nearest ancestor of `startDir` (itself included) holding a `.git` file or
 * directory. Pure `node:fs` walk: no `git` subprocess on read paths.
 */
export function findGitRootInProcess(startDir: string): string | undefined {
  let dir = resolve(startDir);
  for (;;) {
    try {
      const marker = statSync(join(dir, ".git"), { throwIfNoEntry: false });
      if (marker !== undefined && (marker.isDirectory() || marker.isFile())) return dir;
    } catch {
      // fail-open: an unreadable ancestor is not a repository root; keep walking.
    }
    const parent = dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
}

/**
 * The repository's `.rocky/invariants.md`, parsed. Read-only and bounded:
 * undefined when there is no repository, the file is missing, oversized,
 * a symlink, resolves outside the root, or changes during the read.
 * `root` is the walk's spelling of the repository root (not realpath'd), so
 * callers can take paths relative to it with the same spelling as `cwd`.
 */
export function loadRepoInvariants(cwd: string): { root: string; path: string; notes: InvariantNote[] } | undefined {
  const root = findGitRootInProcess(cwd);
  if (root === undefined) return undefined;
  let realRoot: string;
  try {
    realRoot = realpathSync(root);
  } catch {
    // fail-open: an unresolvable root reads as no invariants.
    return undefined;
  }
  const read = readSafePrefix(realRoot, INVARIANTS_REL_PATH, MAX_INVARIANTS_BYTES, false);
  if (read === undefined || !read.complete) return undefined;
  return { root, path: join(root, ".rocky", "invariants.md"), notes: parseInvariants(read.bytes.toString("utf8")).notes };
}

function outsideRoot(rel: string): boolean {
  return rel.length === 0 || rel === ".." || rel.startsWith("../") || rel.startsWith("..\\") || isAbsolute(rel);
}

/** Real path of `target`, or of its nearest existing ancestor with the missing tail re-joined. */
function realpathNearest(target: string): string {
  const tail: string[] = [];
  let head = target;
  for (;;) {
    try {
      return join(realpathSync.native(head), ...tail);
    } catch (error) {
      const parent = dirname(head);
      if (parent === head) throw error;
      tail.unshift(basename(head));
      head = parent;
    }
  }
}

/**
 * `path` (spelled against `cwd`) relative to `root` with `/` separators;
 * undefined outside the root. Lexical first; when that lands outside, both
 * sides are compared by real path, so a symlinked tmpdir (`/var` vs
 * `/private/var`) or a Windows 8.3 short name still matches. A missing file
 * resolves through its nearest existing ancestor, so drift can report it gone.
 */
export function repoRelativePath(root: string, cwd: string, path: string): string | undefined {
  const target = resolve(cwd, path);
  let rel = relative(root, target);
  if (outsideRoot(rel)) {
    try {
      rel = relative(realpathSync.native(root), realpathNearest(target));
    } catch {
      // fail-open: an unresolvable path reads as outside the repository.
      return undefined;
    }
    if (outsideRoot(rel)) return undefined;
  }
  return rel.replace(/\\/gu, "/");
}

/** Local reasons a repo invariant was promoted from: shown once, as the invariant. */
export function promotedInvariantIds(notes: readonly InvariantNote[] | undefined): Set<string> {
  return new Set((notes ?? []).flatMap((note) => note.promotedFrom ?? []));
}

export interface InvariantRationale { record: RationaleRecord; standing: RationaleStanding }

/**
 * One repo invariant as a virtual Tier 0 reason about `relPath`. It lives only
 * for this query and is never written to memory. Witness drift may mark it
 * drifted; it is never stale and never hidden. Without `relPath` there is no
 * file to check witnesses against, so it reads as unanchored. `ts` comes from
 * `Since:` clamped to `[0, now]`: a future or pre-1970 date never makes a
 * reader drop the invariant as an out-of-range record.
 */
export function invariantRationale(
  note: InvariantNote,
  root: string,
  relPath: string | undefined,
  fileCache: Map<string, CachedFileRead>,
  now = Date.now(),
): InvariantRationale {
  const drift = relPath === undefined
    ? { status: "unanchored" as const, witnessMatched: 0, witnessTotal: 0 }
    : evaluateInvariantWitnessDrift(note, relPath, root, fileCache);
  const since = note.since === undefined ? Number.NaN : Date.parse(note.since);
  return {
    record: {
      kind: "rationale",
      id: note.id ?? `inv-${createHash("sha256").update(note.invariant).digest("hex").slice(0, 16)}`,
      ts: Number.isSafeInteger(since) && since >= 0 ? Math.min(since, now) : 0,
      v: 1,
      cwd: root,
      agent: "human",
      rationale_fidelity: "raw",
      source: "human",
      excerpt: note.why === undefined ? note.invariant : `${note.invariant} — ${note.why}`,
      files: relPath === undefined ? [...note.guardedBy] : [relPath],
    },
    standing: {
      tier: "repo-invariant",
      ...drift,
      hidden: false,
      lifecycle: { retired: false, accepted: false, promoted: false },
      exclusiveWarning: false,
      ...(note.id === undefined ? {} : { invariantId: note.id }),
    },
  };
}
