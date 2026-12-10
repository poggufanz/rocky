/**
 * rocky's localhost GUI server.
 *
 * Binds loopback only. Every launch mints a fresh token that the page carries
 * in its URL fragment and sends back on each API call, so another tab on this
 * machine cannot read the memory by guessing the port. Reads only: no route
 * here writes evidence.
 *
 * The one exception to no-egress is `POST /api/ask`, the BYOK proxy. It exists
 * because browsers cannot call model providers cross-origin; the request is
 * forwarded from here instead, and only when the page supplies a key.
 */
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { randomBytes } from "node:crypto";
import { existsSync, lstatSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { basename, dirname, extname, isAbsolute, join, resolve } from "node:path";

import {
  confineCanonicalPath,
  isSameOrUnder,
  readRegularFileBounded,
  readRegularFileBufferBounded,
} from "../core/fs-safety.js";

import { loadMemoryChecked, type MemoryRecord } from "../core/memory-read.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import { publicSettings, readSettings, writeSettings, type GuiSettings } from "./settings.js";
import { providerFor, providerList } from "./models-dev.js";
import { deriveHome } from "../core/home-data.js";
import { describeMemoryCoverage } from "../core/coverage.js";
import { elapsed } from "../ui/rocky.js";
import { fileIndex, getCachedDiff, groupMomentsByChange, defaultDiffIo, lineOverlapPredicate, parsePatch, type DiffRow } from "../core/compare-data.js";
import { resolveContext } from "../core/context-resolve.js";
import { filteredFiles, TEACH_MAX_LINES } from "../core/file-filter.js";
import { repoForPath, type RepoCache } from "../core/repo-groups.js";
import { teachLookup } from "../core/teach.js";
import { buildLadder, calleeNames, collectImports, defaultTeachNeighbor, enclosingFunction, findDefinitionInText, isRelativeSpecifier, resolveRelativePath } from "../core/teach-ladder.js";
import { gitFirstTouch, resolveCommitDiff } from "../core/git-diff.js";
import { bundleGroups, splitRowsByFile, BUNDLE_MAX_FILES, type BundleInput } from "../core/bundle-groups.js";
import {
  gapRungFor,
  renderLadderCard,
  renderLadderExpanded,
  renderWitnessCard,
} from "../core/teach-render.js";
import { resolveRefer, escapeRegExp, type ReferWitness } from "../core/refer-resolve.js";
import { matchConcepts } from "../core/concepts.js";
import { CS_CONCEPT_IDS, explainFor } from "../core/cs-explain.js";
import { loadConfig } from "../core/config-read.js";
import { saveConfigAtomic } from "../core/config.js";
import {
  JEV_MODEL,
  JEV_OPENROUTER_MODEL,
  isUnifiedOpenRouterMode,
  resolveActiveJevKey,
  resolveJevKey,
  resolveOpenRouterKey,
  resolveUnifiedOpenRouterKey,
} from "../ai/jev.js";
import { createOllamaClient } from "../ai/ollama.js";
import { chatByokKeyPresent } from "../ai/chat-llm.js";
import { analyzeExplainDecision } from "../ai/explain-decision.js";
import { executeAnswer } from "../ai/answer.js";
import { InvalidByokEndpointError, validateByokEndpointWithDns } from "../ai/byok-endpoint.js";
// Listening v1 seams: read-only projection plus GUI repo-consent writes.
// handleApi stays read-only; only the consent POST route writes.
import { getRepoConsentDetail, isRepoCaptureAllowed, listConsentedRepos } from "../listening/repo-consent-read.js";
import { listeningStoreUsage, readListeningTail } from "../listening/event-log-read.js";
import { LISTENING_DISK_BUDGET_BYTES_PER_REPO } from "../listening/types.js";
import { projectGraph } from "../listening/graph-store.js";
import { purgeRepoCapture, setRepoCapture } from "../listening/consent.js";
import { repoSlug } from "../listening/store-paths.js";
import { COLLECTOR_TICK_MS, startCollectorLoop, type CollectorLoop } from "../listening/collector-loop.js";

export const DEFAULT_GUI_PORT = 7777;
const READ_CAP_BYTES = 2 * 1024 * 1024;
const MAX_BODY_BYTES = 256 * 1024;
const ASK_TIMEOUT_MS = 60_000;
const MAX_PROMPT_CHARS = 24_000;
const MAX_ASK_IN_FLIGHT = 2;
const CHAT_MAX_MESSAGE_CHARS = 4_000;
const CHAT_DEFAULT_LIMIT = 5;
const CHAT_MAX_LIMIT = 10;
const CHAT_MAX_SNIPPET_CHARS = 500;
let chatInFlight = 0;
const CHAT_MAX_IN_FLIGHT = 2;

/** Jev runs only behind an explicit `decision.engine: "jev"` opt-in; absent = heuristic. */
function readDecisionSelection(): { engine: "heuristic" | "local" | "jev"; jevProvider: "typesafe" | "openrouter" } {
  try {
    const loaded = loadConfig();
    if (loaded.status === "valid" && loaded.config.decision !== undefined) {
      return { engine: loaded.config.decision.engine, jevProvider: loaded.config.decision.jevProvider ?? "typesafe" };
    }
  } catch {
    // An unreadable config keeps the heuristic default; never fail the chat.
  }
  return { engine: "heuristic", jevProvider: "typesafe" };
}

async function chat(
  body: Record<string, unknown>,
  root: string,
): Promise<{ status: number; payload: unknown }> {
  return executeAnswer({
    mode: "chat",
    message: typeof body.message === "string" ? body.message : undefined,
    model: typeof body.model === "string" ? body.model : undefined,
    jev: body.jev === true,
    limit: typeof body.limit === "number" ? body.limit : undefined,
    root,
  });
}

let bundleCache: { key: string; payload: { bundles: unknown[]; unattributed: number } } | null = null;
let bundleInFlight: { key: string; promise: Promise<{ bundles: unknown[]; unattributed: number }> } | null = null;
const ASSET_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..", "assets", "gui");

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
};

/** Applied to every response: no store, no sniff, no referrer, no CORS at all. */
function baseHeaders(type: string): Record<string, string> {
  return {
    "Content-Type": type,
    "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
  };
}

function sendJson(response: ServerResponse, status: number, body: unknown): void {
  response.writeHead(status, baseHeaders("application/json; charset=utf-8"));
  response.end(JSON.stringify(body));
}

/** 403 carries no detail: a prober learns nothing from which check failed. */
function forbid(response: ServerResponse): void {
  response.writeHead(403, baseHeaders("text/plain; charset=utf-8"));
  response.end("no");
}

/** Blocks DNS rebinding: a foreign name resolving here still fails the check. */
function hostAllowed(host: string | undefined, port: number): boolean {
  return host === `127.0.0.1:${port}` || host === `localhost:${port}`;
}

/**
 * A path input may be read two ways: it sits canonically inside the repo the
 * server was launched in, or memory already names it. The dash lists exactly
 * what memory names, so refusing such a read only breaks the page when rocky
 * was launched outside that file's tree.
 *
 * Witnessed paths are still read through `readRegularFileBounded`, which uses
 * `lstatSync` + `NO_FOLLOW_FLAG` + `fstatSync` identity checks so recorded
 * paths cannot be swapped for symlinks after recording.
 */
type ResolvedTarget =
  | { kind: "ok"; path: string }
  | { kind: "missing" }
  | { kind: "forbidden" };

function resolveReadableTarget(root: string, candidate: string, allowWitnessed = true): ResolvedTarget {
  const canonical = confineCanonicalPath(root, candidate);
  if (canonical !== undefined) return { kind: "ok", path: canonical };
  if (allowWitnessed) {
    const recorded = witnessed(candidate);
    if (recorded !== undefined) return { kind: "ok", path: recorded };
  }
  const lexical = resolve(root, candidate);
  if (!isSameOrUnder(lexical, root)) return { kind: "forbidden" };
  try {
    const entry = lstatSync(lexical, { throwIfNoEntry: false });
    return entry === undefined ? { kind: "missing" } : { kind: "forbidden" };
  } catch {
    return { kind: "forbidden" };
  }
}

/** Memory already discloses these paths to the page, so reading one leaks nothing new. */
function witnessed(candidate: string): string | undefined {
  const norm = candidate.replace(/\\/g, "/");
  const recorded = fileIndex(records().list).some((file) => file.path === norm);
  return recorded ? norm : undefined;
}

async function readBody(request: IncomingMessage): Promise<unknown> {
  let size = 0;
  const chunks: Buffer[] = [];
  for await (const chunk of request) {
    size += (chunk as Buffer).length;
    if (size > MAX_BODY_BYTES) throw new Error("body too large");
    chunks.push(chunk as Buffer);
  }
  if (chunks.length === 0) return {};
  return JSON.parse(Buffer.concat(chunks).toString("utf8"));
}

function records(): { list: ReturnType<typeof loadMemoryChecked>["records"]; disclosure: string | undefined } {
  const loaded = loadMemoryChecked();
  // A read that was not whole is disclosed in plain words, whatever made it so:
  // a cap, a race, or lines rocky cannot use. Skipped lines carry no reason code,
  // so the words come from the coverage counters, never from a reason alone.
  const disclosure = describeMemoryCoverage(loaded.coverage, loaded.records.length, { counts: false });
  return { list: loaded.records, disclosure };
}

const ago = (ts: number, now: number): string => {
  const delta = Math.max(0, now - ts);
  if (delta >= 86_400_000) return `${Math.floor(delta / 86_400_000)}d ago`;
  if (delta >= 3_600_000) return `${Math.floor(delta / 3_600_000)}h ago`;
  return `${Math.floor(delta / 60_000)}m ago`;
};

/** One moment as the GUI reads it: identity, labels, and its diff if any. */
function momentsFor(path: string, root: string, now: number) {
  const entry = fileIndex(records().list).find((file) => file.path === path);
  if (entry === undefined) return { changes: [], unattributed: [] };
  const flat = entry.recs.map((rec, index) => {
    const diff = getCachedDiff(path, rec, defaultDiffIo) ?? undefined;
    return {
      id: `${rec.ts}-${index}`,
      kind: rec.kind,
      source: rec.source,
      ts: rec.ts,
      ago: ago(rec.ts, now),
      machine: rec.machine,
      reason: rec.reason,
      summary: rec.summary,
      excerpt: rec.excerpt,
      intent: rec.intent,
      diff,
    };
  });
  return groupMomentsByChange(flat);
}

/** Flat moment list recovered from grouped output: compare, strict, and the
 *  picker need per-moment granularity with diffs intact. */
function flatMoments(grouped: ReturnType<typeof momentsFor>) {
  return [...grouped.changes.flatMap((c) => c.witnesses), ...grouped.unattributed];
}

/**
 * The one cap and the one redaction every prompt leaving this machine goes
 * through: a selected line can carry a key, and the provider must never see
 * it. Callers own the prompt's content; this owns what may cross.
 */
function boundedPrompt(text: string): string {
  const bounded = text.length > MAX_PROMPT_CHARS ? `${text.slice(0, MAX_PROMPT_CHARS)}\n… (prompt truncated)` : text;
  return redactSecretsAtBoundary(bounded);
}



/** Forwards one prompt to the provider the page names. When the page names
 *  the file its question is about, rocky gathers evidence first and quotes what
 *  it found: the model explains evidence, it does not have to imagine code. */
async function ask(body: Record<string, unknown>, root: string): Promise<{ status: number; payload: unknown }> {
  const rel = typeof body.path === "string" ? body.path : undefined;
  const start = typeof body.start === "number" ? body.start : (typeof body.start === "string" ? Number(body.start) : 1);
  const end = typeof body.end === "number" ? body.end : (typeof body.end === "string" ? Number(body.end) : start);
  const commit = typeof body.commit === "string" && /^[0-9a-fA-F]{4,128}$/.test(body.commit) ? body.commit : undefined;
  const symbol = typeof body.symbol === "string" ? body.symbol : undefined;

  return executeAnswer({
    mode: "explain",
    prompt: typeof body.prompt === "string" ? body.prompt : undefined,
    model: typeof body.model === "string" ? body.model : undefined,
    jev: body.jev === true,
    codeContext: rel ? { path: rel, start, end, commit, symbol } : undefined,
    root,
  });
}

async function serveAsset(pathname: string, response: ServerResponse): Promise<void> {
  const rel = pathname === "/" ? "index.html" : pathname.replace(/^\/assets\//, "");
  const target = resolveReadableTarget(ASSET_ROOT, rel, false);
  if (target.kind === "forbidden") return forbid(response);
  if (target.kind === "missing") {
    response.writeHead(404, baseHeaders("text/plain; charset=utf-8")).end("no");
    return;
  }
  const body = readRegularFileBufferBounded(target.path, READ_CAP_BYTES);
  if (body === undefined) {
    response.writeHead(404, baseHeaders("text/plain; charset=utf-8")).end("no");
    return;
  }
  response.writeHead(200, baseHeaders(TYPES[extname(target.path)] ?? "application/octet-stream"));
  response.end(body);
}

async function computeBundles(q = "", repoFilter: string | null = null): Promise<{ bundles: unknown[]; unattributed: number }> {
  const { list } = records();
  const lastRec = list[list.length - 1];
  const cacheKey = `${list.length}:${lastRec ? lastRec.ts : 0}:${q}:${repoFilter ?? ""}`;
  if (bundleCache && bundleCache.key === cacheKey) {
    return bundleCache.payload;
  }
  if (bundleInFlight && bundleInFlight.key === cacheKey) {
    return bundleInFlight.promise;
  }
  const promise = (async () => {
    const files = fileIndex(list);
    const shown = filteredFiles({ files, fquery: q });
    const repos: RepoCache = new Map();
    const inputs: BundleInput[] = [];
    for (const file of shown) {
      const repo = (await repoForPath(file.path, repos)) ?? "";
      if (repoFilter && repo !== repoFilter) continue;
      for (const rec of file.recs) {
        if (!repo) {
          inputs.push({
            path: file.path,
            repo: "",
            rec,
            diff: { rows: [] },
          });
          continue;
        }
        const diff = getCachedDiff(file.path, rec, defaultDiffIo);
        inputs.push({
          path: file.path,
          repo,
          rec,
          diff,
        });
      }
    }
    const result = bundleGroups(inputs);
    const payload = {
      bundles: result.bundles,
      unattributed: result.unattributed.length,
    };
    bundleCache = { key: cacheKey, payload };
    return payload;
  })();

  bundleInFlight = { key: cacheKey, promise };
  try {
    return await promise;
  } finally {
    if (bundleInFlight?.key === cacheKey) {
      bundleInFlight = null;
    }
  }
}

/**
 * Nearest ancestor holding `.git`, so a subfolder pick lifts to its repo
 * root. Realpath'd like setRepoCapture, so a short or aliased spelling
 * still meets the consent key and the store directory.
 */
function gitTopFor(dir: string): string {
  let current = resolve(dir);
  for (;;) {
    if (existsSync(join(current, ".git"))) break;
    const parent = dirname(current);
    if (parent === current) return dir;
    current = parent;
  }
  try {
    return realpathSync(current);
  } catch {
    return current;
  }
}

const LISTEN_REPO_ID = /^[0-9a-f]{32}$/;

/**
 * A Listening repo pick: either a consented-repo id from the context list
 * (the absolute path never crosses the wire) or a typed path, lifted to its
 * Git root. An unknown id resolves to "" (no repo). Resolving never grants.
 */
function resolveListenRepo(value: string | null): string {
  const picked = (value ?? "").trim();
  if (LISTEN_REPO_ID.test(picked)) return listConsentedRepos().find((key) => repoSlug(key) === picked) ?? "";
  if (picked.length === 0 || !isAbsolute(picked)) return picked;
  return gitTopFor(picked);
}

function listenRepoParam(url: URL): string {
  return resolveListenRepo(url.searchParams.get("repo") ?? url.searchParams.get("repoRoot"));
}

async function handleApi(
  pathname: string,
  url: URL,
  request: IncomingMessage,
  response: ServerResponse,
  root: string,
  collectors?: CollectorLoop,
): Promise<void> {
  const now = Date.now();

  if (pathname === "/api/home") {
    const { list, disclosure } = records();
    return sendJson(response, 200, deriveHome(list, disclosure, now));
  }

  if (pathname === "/api/files") {
    const files = fileIndex(records().list);
    const q = url.searchParams.get("q") ?? "";
    const shown = filteredFiles({ files, fquery: q });
    // one cache per answer: the dash's files share the same few repo walks
    const repos: RepoCache = new Map();
    return sendJson(response, 200, await Promise.all(shown.map(async (f) => {
      // the newest record names what this file was last recorded doing, so the
      // repo filter can card each group with its latest intent and age
      let newest: (typeof f.recs)[number] | undefined;
      for (const rec of f.recs) {
        if (newest === undefined || (rec.ts ?? 0) > (newest.ts ?? 0)) newest = rec;
      }
      const rawLabel = (newest?.summary ?? newest?.reason ?? newest?.excerpt ?? newest?.intent ?? newest?.kind ?? "")
        .replace(/\s+/g, " ")
        .trim();
      const span = newest ? elapsed(Math.max(0, now - (newest.ts ?? 0))) : "";
      return {
        path: f.path,
        count: f.count,
        repo: await repoForPath(f.path, repos),
        last: newest ? {
          label: redactSecretsAtBoundary(rawLabel).slice(0, 140),
          agoText: span === "just now" ? span : `${span} ago`,
          ts: newest.ts ?? 0,
        } : null,
      };
    })));
  }

  if (pathname === "/api/file") {
    const rel = url.searchParams.get("path") ?? "";
    const target = resolveReadableTarget(root, rel);
    if (target.kind === "forbidden") return forbid(response);
    if (target.kind === "missing") return sendJson(response, 200, { lines: [], missing: true });
    const text = readRegularFileBounded(target.path, READ_CAP_BYTES);
    if (text === undefined) return sendJson(response, 200, { lines: [], missing: true });
    const raw = text.split(/\r?\n/);
    const capped = raw.length > TEACH_MAX_LINES ? raw.slice(0, TEACH_MAX_LINES) : raw;
    return sendJson(response, 200, { lines: capped, truncated: raw.length > TEACH_MAX_LINES });
  }

  if (pathname === "/api/moments") {
    const rel = url.searchParams.get("path") ?? "";
    const all = flatMoments(momentsFor(rel, root, now));
    if (url.searchParams.get("strict") !== "1") return sendJson(response, 200, all);
    // strict keeps only the moments touching the same lines as the other side
    const near = url.searchParams.get("near");
    const anchor = all.find((m) => m.id === near);
    const related = lineOverlapPredicate(rel);
    const kept = anchor === undefined
      ? all.filter((m) => m.diff !== undefined)
      : all.filter((m) => m.id === anchor.id || related(anchor as never, m as never));
    return sendJson(response, 200, kept);
  }

  if (pathname === "/api/compare") {
    const rel = url.searchParams.get("path") ?? "";
    const a = url.searchParams.get("a");
    const b = url.searchParams.get("b");
    const grouped = momentsFor(rel, root, now);
    if (a === null || b === null) return sendJson(response, 200, grouped);
    const all = flatMoments(grouped);
    const pick = (id: string) => {
      const found = all.find((m) => m.id === id);
      return found ? { record: found, diff: found.diff ?? null } : null;
    };
    return sendJson(response, 200, { A: pick(a), B: pick(b) });
  }

  if (pathname === "/api/bundles") {
    const q = url.searchParams.get("q") ?? "";
    const repoFilter = url.searchParams.get("repo");
    const payload = await computeBundles(q, repoFilter);
    return sendJson(response, 200, payload);
  }

  if (pathname === "/api/bundle") {
    const commit = url.searchParams.get("commit");
    if (!commit || !/^[0-9a-fA-F]{4,128}$/.test(commit)) {
      return sendJson(response, 400, { error: "A commit sha is required." });
    }
    const resolved = resolveCommitDiff({ sha: commit, cwd: root });
    if (resolved === undefined) {
      return sendJson(response, 200, null);
    }
    const rows = parsePatch(resolved.diff);
    const byFile = splitRowsByFile(rows);
    const files = Array.from(byFile.entries()).map(([path, fileRows]) => ({ path, rows: fileRows }));
    const total = files.length;
    const capped = files.slice(0, BUNDLE_MAX_FILES);
    const truncated = resolved.truncated || total > BUNDLE_MAX_FILES;
    return sendJson(response, 200, {
      commit: resolved.commit,
      files: capped,
      truncated,
      total,
    });
  }

  if (pathname === "/api/refer") {
    const rel = url.searchParams.get("path");
    if (!rel) {
      return sendJson(response, 400, { error: "A file path is required." });
    }
    const target = resolveReadableTarget(root, rel);
    if (target.kind === "forbidden") return forbid(response);
    if (target.kind === "missing") return sendJson(response, 200, null);

    const text = readRegularFileBounded(target.path, READ_CAP_BYTES);
    if (text === undefined) return sendJson(response, 200, null);
    const raw = text.split(/\r?\n/);
    const capped = raw.length > TEACH_MAX_LINES ? raw.slice(0, TEACH_MAX_LINES) : raw;
    const fileText = capped.join("\n");

    const lineParam = url.searchParams.get("line");
    const line = lineParam !== null && !isNaN(Number(lineParam)) && Number(lineParam) > 0
      ? Math.floor(Number(lineParam))
      : 1;
    const symbolParam = url.searchParams.get("symbol");
    const symbol = symbolParam !== null && symbolParam.trim().length > 0 ? symbolParam.trim() : undefined;

    let targetSymbol = symbol ?? "";
    if (!targetSymbol) {
      const lines = fileText.split(/\r?\n/);
      const lineIndex = line - 1;
      const lineText = lineIndex >= 0 && lineIndex < lines.length ? (lines[lineIndex] ?? "") : "";
      const callees = calleeNames(lineText);
      targetSymbol = callees[0] ?? "";
    }

    const witnesses: ReferWitness[] = [];
    const texts = new Map<string, string>();

    if (targetSymbol.length > 0) {
      const symbolRe = new RegExp(`\\b${escapeRegExp(targetSymbol)}\\b`);
      const { list } = records();
      const files = fileIndex(list);
      let matchedFiles = 0;
      for (const file of files) {
        if (matchedFiles >= 20) break;
        let matchedText: string | undefined;
        for (const rec of file.recs) {
          for (const candidate of [rec.excerpt, rec.reason, rec.intent]) {
            if (typeof candidate === "string" && symbolRe.test(candidate)) {
              matchedText = candidate;
              break;
            }
          }
          if (matchedText !== undefined) break;
        }

        if (matchedText !== undefined) {
          matchedFiles += 1;
          const matchLine = matchedText.split(/\r?\n/).find((l) => symbolRe.test(l)) ?? matchedText;
          witnesses.push({
            path: file.path,
            line: 0,
            text: matchLine.trim(),
          });

          if (texts.size < 10) {
            const neighborFull = confineCanonicalPath(root, file.path) ?? witnessed(file.path);
            if (neighborFull !== undefined) {
              const content = readRegularFileBounded(neighborFull, 64 * 1024);
              if (content !== undefined) {
                texts.set(file.path, content);
              }
            }
          }
        }
      }
    }

    const result = resolveRefer({
      path: rel,
      fileText,
      line,
      symbol,
      readNeighbor: defaultTeachNeighbor(target.path, root),
      texts,
      witnesses,
    });

    if (result.definition !== null) {
      result.definition.text = redactSecretsAtBoundary(result.definition.text);
      if (result.definition.jsdoc !== undefined) {
        result.definition.jsdoc = redactSecretsAtBoundary(result.definition.jsdoc);
      }
    }
    for (const ref of result.references) {
      ref.text = redactSecretsAtBoundary(ref.text);
    }

    return sendJson(response, 200, result);
  }

  if (pathname === "/api/teach" && request.method === "POST") {
    const body = (await readBody(request)) as Record<string, unknown>;
    const rel = String(body.path ?? "");
    let start = Number(body.start ?? 0);
    let end = Number(body.end ?? 0);
    const target = resolveReadableTarget(root, rel);
    if (target.kind === "forbidden") return forbid(response);

    const content = target.kind === "ok" ? readRegularFileBounded(target.path, READ_CAP_BYTES) : undefined;
    const lines = content !== undefined ? content.split(/\r?\n/) : [];
    const snippet = lines.slice(Math.max(0, start - 1), end).join("\n");
    const { list } = records();

    let expanded: { start: number; end: number; why: string } | undefined;
    if (body.expand === 1 && start === end) {
      let rows: DiffRow[] | undefined;
      const commit = typeof body.commit === "string" ? body.commit : "";
      if (/^[0-9a-fA-F]{4,128}$/.test(commit)) {
        const resolved = resolveCommitDiff({ sha: commit, cwd: root });
        if (resolved !== undefined) {
          const parsedRows = parsePatch(resolved.diff);
          const byFile = splitRowsByFile(parsedRows);
          for (const [diffPath, fileRows] of byFile.entries()) {
            if (diffPath === rel || diffPath.endsWith("/" + rel) || rel.endsWith("/" + diffPath)) {
              rows = fileRows;
              break;
            }
          }
        }
      }
      const ctx = resolveContext({
        fileText: lines.join("\n"),
        line: start,
        ...(rows !== undefined ? { rows } : {}),
      });
      start = ctx.start;
      end = ctx.end;
      expanded = { start: ctx.start, end: ctx.end, why: ctx.why };
    }

    const hit = teachLookup(list, { path: rel, snippet, cwd: root });
    const ladder = buildLadder({
      file: rel,
      startLine: start,
      endLine: end,
      fileText: lines.join("\n"),
      readNeighbor: defaultTeachNeighbor(rel, root),
    });
    if (hit !== undefined) {
      const card = renderWitnessCard(hit, gapRungFor(hit, ladder));
      const base = expanded !== undefined ? { ...card, expanded } : card;
      try {
        // Unified OpenRouter mode shares the main credential with the Jev path;
        // otherwise the active provider path resolves its own slot.
        const teachStored = readSettings();
        const teachUnified = isUnifiedOpenRouterMode(teachStored.provider, teachStored.endpoint);
        const teachSelection = readDecisionSelection();
        const teachProvider = teachUnified ? "openrouter" : teachSelection.jevProvider;
        const teachApiKey = teachUnified
          ? resolveUnifiedOpenRouterKey(process.env, teachStored.key)
          : resolveActiveJevKey(teachSelection.jevProvider, process.env, teachStored.jevKey, teachStored.openRouterKey);
        const trace = await analyzeExplainDecision({
          query: snippet.slice(0, 1000),
          candidates: [{
            ref: hit.record.id,
            kind: "explain",
            snippet: redactSecretsAtBoundary(hit.record.snippet ?? hit.record.code).slice(0, 500),
          }],
        }, { outcome: "teach", provider: teachProvider, apiKey: teachApiKey || undefined });
        if (trace !== undefined) return sendJson(response, 200, { ...base, decision: trace });
      } catch {
        // Analysis is advisory: the witness card stands on its own.
      }
      return sendJson(response, 200, base);
    }
    if (ladder.rungs.length > 0) {
      const card = renderLadderCard(rel, `${start}-${end}`, ladder);
      const payload = { ...card, rungs: renderLadderExpanded(ladder) };
      return sendJson(response, 200, expanded !== undefined ? { ...payload, expanded } : payload);
    }
    return sendJson(response, 200, null);
  }

  if (pathname === "/api/providers") {
    return sendJson(response, 200, await providerList());
  }

  if (pathname === "/api/provider") {
    // an endpoint the catalogue does not know returns nothing, so the page
    // offers no models rather than a wrong list
    const found = await providerFor(url.searchParams.get("endpoint") ?? "");
    return sendJson(response, 200, found ?? null);
  }
  if (pathname === "/api/chat-models") {
    // Model picker backing: the 1 keyed BYOK model named in settings
    // (with its human-friendly catalogue label if available), plus the
    // pinned Jev model of the ACTIVE provider when its key is present.
    // In unified OpenRouter mode the active provider is always
    // openrouter and the shared main credential (env OPENROUTER_API_KEY wins,
    // stored main key falls back) is the only presence signal — the Jev slots
    // are never read. Offline/absent BYOK falls back to Ollama or empty list.
    const stored = readSettings();
    const unified = isUnifiedOpenRouterMode(stored.provider, stored.endpoint);
    const provider = unified ? "openrouter" : readDecisionSelection().jevProvider;
    const byId: Record<string, string> = {};
    if (stored.endpoint.length > 0 && stored.model.length > 0 &&
      chatByokKeyPresent(stored.provider, stored.endpoint, stored.key)) {
      let label = stored.model;
      try {
        const info = await providerFor(stored.endpoint);
        const match = info?.models.find((m) => m.id === stored.model);
        if (match?.name) label = match.name;
      } catch {
        // fallback to model id
      }
      byId[stored.model] = label;
    }
    if (provider === "openrouter") {
      const shared = unified ? resolveUnifiedOpenRouterKey(process.env, stored.key) : resolveOpenRouterKey(process.env, stored.openRouterKey);
      if (shared.length > 0 && byId[JEV_OPENROUTER_MODEL] === undefined) {
        byId[JEV_OPENROUTER_MODEL] = JEV_OPENROUTER_MODEL;
      }
    } else if (resolveJevKey(process.env, stored.jevKey).length > 0 && byId[JEV_MODEL] === undefined) {
      byId[JEV_MODEL] = JEV_MODEL;
    }
    if (Object.keys(byId).length === 0) {
      try {
        const installed = await createOllamaClient().listInstalledModels();
        for (const model of installed) {
          if (model.name.length > 0 && byId[model.name] === undefined) byId[model.name] = model.name;
        }
      } catch {
        // Ollama offline: the picker still offers BYOK/Jev, never an error.
      }
    }
    return sendJson(response, 200, {
      models: Object.entries(byId).map(([id, label]) => ({ id, label })),
    });
  }
  if (pathname === "/api/settings") {
    if (request.method === "POST") {
      const patch = (await readBody(request)) as Record<string, unknown>;
      if (typeof patch.endpoint === "string" && patch.endpoint.trim().length > 0) {
        const check = await validateByokEndpointWithDns(patch.endpoint);
        if (!check.ok) {
          return sendJson(response, 400, { error: check.error });
        }
      }
      // The GUI provider selector writes the non-secret choice into config.json
      // (strict allowlist); keys stay in gui.json via writeSettings. A failed
      // provider write keeps the previous public settings so the page can retry.
      const requested = patch.jevProvider;
      if (requested !== undefined) {
        if (requested !== "typesafe" && requested !== "openrouter") {
          return sendJson(response, 400, { error: "unknown jev provider" });
        }
        try {
          const loaded = loadConfig();
          if (loaded.status === "invalid") throw new Error("invalid config");
          const decision = { ...(loaded.config.decision ?? { engine: "heuristic" as const }), jevProvider: requested as "typesafe" | "openrouter" };
          saveConfigAtomic({ ...loaded.config, decision }, loaded.path);
        } catch {
          return sendJson(response, 200, { ...publicSettings(readSettings()), jevProvider: readDecisionSelection().jevProvider });
        }
      }
      try {
        const saved = writeSettings(patch);
        return sendJson(response, 200, { ...publicSettings(saved), jevProvider: readDecisionSelection().jevProvider });
      } catch (error) {
        if (error instanceof InvalidByokEndpointError) {
          return sendJson(response, 400, { error: error.message });
        }
        throw error;
      }
    }
    return sendJson(response, 200, { ...publicSettings(readSettings()), jevProvider: readDecisionSelection().jevProvider });
  }

  if (pathname === "/api/ask" && request.method === "POST") {
    const body = (await readBody(request)) as Record<string, unknown>;
    const { status, payload } = await ask(body, root);
    return sendJson(response, status, payload);
  }

  if (pathname === "/api/chat" && request.method === "POST") {
    const body = (await readBody(request)) as Record<string, unknown>;
    const { status, payload } = await chat(body, root);
    return sendJson(response, status, payload);
  }

  if (pathname === "/api/cs-explain") {
    const rel = url.searchParams.get("path") ?? "";
    const start = Number(url.searchParams.get("start") ?? "1");
    const end = Number(url.searchParams.get("end") ?? String(start));
    const target = resolveReadableTarget(root, rel);
    if (target.kind === "forbidden") return forbid(response);
    if (target.kind === "missing") return sendJson(response, 200, null);
    const text = readRegularFileBounded(target.path, READ_CAP_BYTES);
    if (text === undefined) return sendJson(response, 200, null);
    try {
      const raw = text.split(/\r?\n/);
      const s = Math.max(1, Math.floor(start) || 1);
      const e = Math.max(s, Math.floor(end) || s);
      const snippet = raw.slice(Math.max(0, s - 1), e).join("\n").slice(0, 2000);
      const hit = matchConcepts(`${rel} ${snippet}`).find((h) => (CS_CONCEPT_IDS as readonly string[]).includes(h.concept.id));
      if (hit === undefined) return sendJson(response, 200, null);
      const built = explainFor(hit.concept.id, snippet);
      if (built === undefined) return sendJson(response, 200, null);
      return sendJson(response, 200, {
        conceptId: redactSecretsAtBoundary(built.conceptId),
        definition: redactSecretsAtBoundary(built.definition),
        trace: built.trace.map((l) => redactSecretsAtBoundary(l)),
        check: redactSecretsAtBoundary(built.check),
      });
    } catch {
      return sendJson(response, 200, null);
    }
  }
  if (pathname === "/api/listening/events") {
    const repo = listenRepoParam(url);
    const limitRaw = Number(url.searchParams.get("limit") ?? "50");
    const limit = Number.isFinite(limitRaw) ? Math.min(Math.max(1, Math.floor(limitRaw)), 200) : 50;
    const cursor = url.searchParams.get("cursor") ?? undefined;
    const newest = url.searchParams.get("newest") === "1";
    if (!repo) return sendJson(response, 400, { error: "A repo root is required." });
    try {
      if (!isRepoCaptureAllowed(repo)) {
        return sendJson(response, 200, { events: [], nextCursor: cursor ?? "", coverage: "unknown", consent: false });
      }
      const tail = readListeningTail(repo, { limit, newest, ...(cursor === undefined ? {} : { cursor }) });
      return sendJson(response, 200, { ...tail, consent: true });
    } catch {
      return sendJson(response, 200, { events: [], nextCursor: cursor ?? "", coverage: "unknown", consent: "unknown" });
    }
  }

  if (pathname === "/api/listening/graph") {
    const repo = listenRepoParam(url);
    const limitRaw = Number(url.searchParams.get("limit") ?? "200");
    const limit = Number.isFinite(limitRaw) ? Math.min(Math.max(1, Math.floor(limitRaw)), 500) : 200;
    if (!repo) return sendJson(response, 400, { error: "A repo root is required." });
    try {
      if (!isRepoCaptureAllowed(repo)) {
        return sendJson(response, 200, { nodes: [], edges: [], coverage: { status: "unknown", reasons: ["no-repo-consent"] }, truncated: false, consent: false });
      }
      const episode = url.searchParams.get("episode");
      const session = url.searchParams.get("session");
      const file = url.searchParams.get("file");
      const sinceRaw = url.searchParams.get("since");
      const untilRaw = url.searchParams.get("until");
      const q = {
        ...(episode ? { episode } : {}),
        ...(session ? { session } : {}),
        ...(file ? { file } : {}),
        ...(sinceRaw && Number.isFinite(Number(sinceRaw)) ? { since: Number(sinceRaw) } : {}),
        ...(untilRaw && Number.isFinite(Number(untilRaw)) ? { until: Number(untilRaw) } : {}),
        limit,
      };
      return sendJson(response, 200, { ...projectGraph(repo, q), consent: true });
    } catch {
      return sendJson(response, 200, { nodes: [], edges: [], coverage: { status: "unknown", reasons: ["projection-unavailable"] }, truncated: false, consent: "unknown" });
    }
  }
  if (pathname === "/api/listening/context") {
    // Read-only picker source for the Listening tab: the launch repo (its Git
    // root, which the viewer already launched from) plus every OTHER consented
    // repo as {id, label} only. The id is the store slug hash and the label a
    // folder name, so no consented absolute path reaches a token holder; the
    // GUI sends the id back and the server resolves it. Listing grants
    // nothing and starts no capture; only the explicit consent POST writes.
    const launch = gitTopFor(root);
    try {
      const launchId = repoSlug(launch);
      const repos = listConsentedRepos()
        .filter((key) => repoSlug(key) !== launchId)
        .map((key) => ({ id: repoSlug(key), label: basename(key) || key.slice(-24) }));
      return sendJson(response, 200, { launchRoot: launch, launchLabel: basename(launch), launchConsented: isRepoCaptureAllowed(launch), repos });
    } catch {
      return sendJson(response, 200, { launchRoot: launch, launchLabel: basename(launch), launchConsented: false, repos: [] });
    }
  }
  if (pathname === "/api/listening/consent") {
    // Replies carry {id, label}, never the resolved root: an id pick must
    // not turn back into an absolute path on the wire.
    if (request.method === "GET") {
      const repo = listenRepoParam(url);
      if (!repo) return sendJson(response, 400, { error: "A repo root is required." });
      try {
        const detail = getRepoConsentDetail(repo);
        const usage = { ...listeningStoreUsage(repo), budgetBytes: LISTENING_DISK_BUDGET_BYTES_PER_REPO };
        return sendJson(response, 200, { allowed: detail.allowed, id: repoSlug(repo), label: basename(repo), usage });
      } catch {
        return sendJson(response, 200, { allowed: false, id: "", label: basename(repo) });
      }
    }
    if (request.method === "POST") {
      const body = (await readBody(request)) as Record<string, unknown>;
      const target = resolveListenRepo(typeof body.repo === "string" ? body.repo : url.searchParams.get("repo"));
      const action = body.action;
      if (!target) return sendJson(response, 400, { error: "A repo root is required." });
      if (action !== "allow" && action !== "revoke" && action !== "purge") {
        return sendJson(response, 400, { error: "Action must be allow, revoke, or purge." });
      }
      if (body.yes !== true) {
        return sendJson(response, 403, { ok: false, reason: "requires-confirmation" });
      }
      if (action === "purge") {
        try {
          const purged = purgeRepoCapture(target, { yes: true, actor: "gui", onRevoke: "delete" });
          // revoke inside purge releases the lease on the next tick
          collectors?.kick();
          if (!purged.ok) return sendJson(response, 400, { ok: false, reason: purged.reason });
          return sendJson(response, 200, { ok: true, id: repoSlug(target), label: basename(target), freedBytes: purged.freedBytes, ...(purged.cardsIncomplete ? { cardsIncompleteCount: purged.cardsIncomplete.length } : {}) });
        } catch {
          return sendJson(response, 500, { error: "Cannot reach the listening store." });
        }
      }
      try {
        const result = setRepoCapture(target, action === "allow", { yes: true, actor: "gui", onRevoke: "delete" });
        if (!result.ok) return sendJson(response, 400, { ok: false, reason: result.reason });
        // allow starts capture on the next tick now; revoke releases the lease
        collectors?.kick();
        return sendJson(response, 200, { ok: true, id: repoSlug(target), label: basename(target) });
      } catch {
        return sendJson(response, 500, { error: "Cannot reach the consent store." });
      }
    }
    return sendJson(response, 405, { error: "This route accepts GET or POST." });
  }
  response.writeHead(404, baseHeaders("text/plain; charset=utf-8")).end("no");
}

export interface GuiHandle {
  port: number;
  token: string;
  url: string;
  close: () => Promise<void>;
}

/** Starts the surface. Resolves once bound, so the caller can print the URL. */
export function startGui(options: { port?: number; root?: string; collect?: boolean } = {}): Promise<GuiHandle> {
  const token = randomBytes(16).toString("hex");
  const root = resolve(options.root ?? process.cwd());
  const wanted = options.port ?? DEFAULT_GUI_PORT;
  let boundPort = wanted;
  // Opt-in (the CLI passes it): an embedded or test server never captures.
  let collectors: CollectorLoop | undefined;

  const server = createServer((request, response) => {
    void (async () => {
      try {
        const addr = server.address();
        const port = typeof addr === "object" && addr !== null ? addr.port : boundPort;
        if (!hostAllowed(request.headers.host, port)) return forbid(response);
        const url = new URL(request.url ?? "/", `http://127.0.0.1:${port}`);
        const pathname = url.pathname;

        if (pathname.startsWith("/api/")) {
          // the shell and its assets load before any script can send a header,
          // so only the api is token-gated
          if (request.headers["x-rocky-token"] !== token) return forbid(response);
          return await handleApi(pathname, url, request, response, root, collectors);
        }
        if (pathname === "/" || pathname.startsWith("/assets/")) {
          return await serveAsset(pathname, response);
        }
        response.writeHead(404, baseHeaders("text/plain; charset=utf-8")).end("no");
      } catch {
        // one bad request never takes the server down with it
        if (!response.headersSent) sendJson(response, 500, { error: "The request could not be handled." });
        else response.end();
      }
    })();
  });

  return new Promise((done, fail) => {
    const bind = (port: number, retry: boolean): void => {
      server.once("error", (error: NodeJS.ErrnoException) => {
        // the wanted port being busy is not a failure: take any free one
        if (retry && error.code === "EADDRINUSE") return bind(0, false);
        fail(error);
      });
      server.listen(port, "127.0.0.1", () => {
        const addr = server.address();
        boundPort = typeof addr === "object" && addr !== null ? addr.port : port;
        if (options.collect === true) collectors = startCollectorLoop({ proc: "gui", fullEveryMs: COLLECTOR_TICK_MS });
        done({
          port: boundPort,
          token,
          url: `http://127.0.0.1:${boundPort}/#${token}`,
          close: async () => {
            await collectors?.stop();
            return new Promise<void>((shut) => {
              if (typeof (server as any).closeAllConnections === "function") {
                (server as any).closeAllConnections();
              }
              server.close(() => shut());
            });
          },
        });
      });
    };
    bind(wanted, wanted !== 0);
  });
}
