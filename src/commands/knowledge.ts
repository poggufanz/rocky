import { createHash } from "node:crypto";
import { basename } from "node:path";
import {
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  type CachedFileRead,
} from "../core/anchor-status.js";
import { buildProblems, type AttemptOutcome, type ProblemEntry } from "../core/attempts.js";
import {
  findGitRootInProcess,
  invariantRationale,
  loadRepoInvariants,
  promotedInvariantIds,
  type InvariantNote,
} from "../core/invariants.js";
import {
  boundTripleRecord,
  canonicalPath,
  isLifecycleRationaleSource,
  isOperationalMemoryRecord,
  loadMemoryChecked,
  sameCwd,
  type ExplainRecord,
  type FailureRecord,
  type FixRecord,
  type MemoryCoverage,
  type MemoryRecord,
  type NoteRecord,
  type RationaleRecord,
  type TripleRecord,
} from "../core/memory-read.js";
import { sanitizeMultilineBlock, sanitizeTestimony } from "../core/redact.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { listAllRepoDecisions } from "../listening/repo-consent-read.js";
import { detail, say } from "../ui/rocky.js";

export type KnowledgeKind = "rules" | "invariants" | "attempts" | "memory";
export type KnowledgeStatusFilter = "all" | "active" | "needs_review" | "stale" | "retired";
export type KnowledgeAction = "accept" | "promote" | "retire" | "not_useful";

export const KNOWLEDGE_LIMIT_DEFAULT = 30;
export const KNOWLEDGE_LIMIT_MAX = 50;
export const KNOWLEDGE_EXCERPT_MAX_CHARS = 240;
export const KNOWLEDGE_BODY_MAX_CHARS = 16 * 1024;
export const KNOWLEDGE_ATTEMPT_ROWS_MAX = 25;
export const KNOWLEDGE_ATTEMPT_FILES_MAX = 5;

const VALID_KINDS: ReadonlySet<string> = new Set(["rules", "invariants", "attempts", "memory"]);
const VALID_STATUSES: ReadonlySet<string> = new Set(["all", "active", "needs_review", "stale", "retired"]);

const LIST_USAGE =
  "usage: rocky knowledge list --kind <rules|invariants|attempts|memory> [--repo <root>] [--status <all|active|needs_review|stale|retired>] [--search <q>] [--cursor <offset>] [--limit <n>] --json";
const DETAIL_USAGE =
  "usage: rocky knowledge detail --kind <rules|invariants|attempts|memory> --id <id> [--repo <root>] --json";

export interface KnowledgeAttemptMeta {
  attemptCount: number;
  latestOutcome: AttemptOutcome;
  firstSeenMs: number;
  lastSeenMs: number;
  primaryCmd: string;
}

export interface KnowledgeAttemptRow {
  failureId: string;
  tsMs: number;
  cmd: string;
  sameAsPrimaryCmd: boolean;
  outcome: AttemptOutcome;
  changeState: "observed" | "testimony" | "unknown";
  changeFiles: string[];
  changeMore: number;
  cardId?: string;
}

export interface KnowledgeAttemptGroup {
  problemId: string;
  keyStrength: "output" | "command";
  primaryCmd: string;
  signature: string[];
  firstSeenMs: number;
  lastSeenMs: number;
  totalAttempts: number;
  latestOutcome: AttemptOutcome;
  truncatedAttempts: number;
  attempts: KnowledgeAttemptRow[];
}

export interface KnowledgeItem {
  id: string;
  kind: KnowledgeKind;
  repo_key: string;
  repo_name: string;
  title: string;
  excerpt: string;
  status: string;
  tier: string | null;
  files: string[];
  created_ms: number;
  updated_ms: number | null;
  attemptMeta?: KnowledgeAttemptMeta;
}

export interface KnowledgeCitation {
  file: string;
  line: number | null;
  quote: string;
}

export interface KnowledgeDetail {
  id: string;
  kind: KnowledgeKind;
  repo_key: string;
  repo_name: string;
  title: string;
  body: string;
  status: string;
  tier: string | null;
  anchor_status: string | null;
  files: string[];
  symbols: string[];
  citations: KnowledgeCitation[];
  allowed_actions: KnowledgeAction[];
  created_ms: number;
  updated_ms: number | null;
  attemptGroup?: KnowledgeAttemptGroup;
}

export interface KnowledgeListResult {
  items: KnowledgeItem[];
  totalEstimate: number;
  nextCursor: string | null;
}

export interface KnowledgeCommandDeps {
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  now?: number;
  records?: readonly MemoryRecord[];
  out?: (line: string) => void;
}

function truncateChars(text: string, maxChars: number): string {
  const chars = [...text];
  if (chars.length <= maxChars) return text;
  if (maxChars <= 1) return chars.slice(0, maxChars).join("");
  return `${chars.slice(0, maxChars - 1).join("").trimEnd()}…`;
}

function cleanSingleLine(raw: string): string {
  return sanitizeTestimony(raw).replace(/\s+/gu, " ").trim();
}

function cleanBlock(raw: string): string {
  return truncateChars(sanitizeMultilineBlock(raw).trim(), KNOWLEDGE_BODY_MAX_CHARS);
}

function repoIdentity(dir: string): { repoKey: string; repoName: string } {
  const trimmed = dir.trim();
  if (trimmed.length === 0) return { repoKey: "", repoName: "global" };
  const key = canonicalPath(trimmed);
  const name = basename(trimmed) || basename(key) || "global";
  return { repoKey: key, repoName: name };
}

function matchesRepoFilter(recordCwd: string, repoRoot: string | undefined): boolean {
  if (repoRoot === undefined) return true;
  if (sameCwd(recordCwd, repoRoot, process.platform)) return true;
  const normRecord = canonicalPath(recordCwd);
  const normRoot = canonicalPath(repoRoot);
  return normRoot.length > 0 && normRecord.startsWith(`${normRoot}/`);
}

function matchesSearch(search: string | undefined, fields: readonly string[]): boolean {
  if (search === undefined) return true;
  const query = search.trim().toLowerCase();
  if (query.length === 0) return true;
  const haystack = fields.join(" ").toLowerCase();
  if (haystack.includes(query)) return true;
  const tokens = query.split(/\s+/u).filter((t) => t.length > 0);
  return tokens.length > 0 && tokens.every((token) => haystack.includes(token));
}

function computeInvariantId(repoKey: string, note: InvariantNote): string {
  if (note.id !== undefined && note.id.trim().length > 0) return note.id.trim();
  const digest = createHash("sha256")
    .update(`${repoKey}\n${note.invariant}\n${note.guardedBy.join(",")}`, "utf8")
    .digest("hex")
    .slice(0, 12);
  return `inv-${digest}`;
}

function lifecycleUpdatedMap(records: readonly MemoryRecord[]): Map<string, number> {
  const updated = new Map<string, number>();
  for (const record of records) {
    if (record.kind !== "rationale" || !isLifecycleRationaleSource(record.source)) continue;
    if (record.target === undefined) continue;
    const prev = updated.get(record.target) ?? 0;
    if (record.ts > prev) updated.set(record.target, record.ts);
  }
  return updated;
}

interface RuleEntry {
  item: KnowledgeItem;
  detail: KnowledgeDetail;
}

function buildRuleEntries(
  records: readonly MemoryRecord[],
  fallbackCwd: string,
  now: number,
  repoRoot: string | undefined,
): RuleEntry[] {
  const lifecycle = foldRationaleLifecycle(records);
  const updatedByTarget = lifecycleUpdatedMap(records);
  const fileCache = new Map<string, CachedFileRead>();
  const promotedByCwd = new Map<string, Set<string>>();
  const seen = new Set<string>();
  const out: RuleEntry[] = [];

  const getPromotedFor = (cwd: string): Set<string> => {
    const key = canonicalPath(cwd);
    const cached = promotedByCwd.get(key);
    if (cached !== undefined) return cached;
    const inv = loadRepoInvariants(cwd);
    const ids = promotedInvariantIds(inv?.notes);
    promotedByCwd.set(key, ids);
    return ids;
  };

  for (const record of records) {
    if (record.kind !== "rationale" || isLifecycleRationaleSource(record.source)) continue;
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    if (!isOperationalMemoryRecord(record, now)) continue;
    const effectiveCwd = record.cwd || fallbackCwd;
    if (!matchesRepoFilter(effectiveCwd, repoRoot)) continue;

    const standing = evaluateRationaleStanding(record, lifecycle, effectiveCwd, fileCache);
    const promoted = standing.lifecycle.promoted || getPromotedFor(effectiveCwd).has(record.id);
    const retired = standing.lifecycle.retired || standing.lifecycle.supersededBy !== undefined || promoted;

    let status: string;
    if (retired) status = "retired";
    else if (standing.status === "stale") status = "stale";
    else if (record.source === "propose" && !standing.lifecycle.accepted) status = "needs_review";
    else status = "active";

    let tier: string;
    if (promoted) tier = "T0";
    else if (record.source === "propose" && !standing.lifecycle.accepted) tier = "proposal";
    else tier = "T1";

    const cleanBody = cleanBlock(record.excerpt);
    const singleLine = cleanSingleLine(record.excerpt);
    const title = truncateChars(singleLine, 100);
    const excerpt = truncateChars(singleLine, KNOWLEDGE_EXCERPT_MAX_CHARS);
    const files = (record.files ?? []).map((f) => sanitizeTestimony(f));
    const symbols = (record.claimSymbols ?? []).map((s) => sanitizeTestimony(s));
    const citations: KnowledgeCitation[] = (record.citations ?? []).map((c) => ({
      file: sanitizeTestimony(c.path),
      line: c.lineStart ?? null,
      quote: cleanSingleLine(c.witnessTokens.join(" ")),
    }));

    const allowed_actions: KnowledgeAction[] = [];
    if (!retired) {
      if (status === "needs_review") allowed_actions.push("accept");
      if (files.length > 0 && standing.status !== "stale") allowed_actions.push("promote");
      allowed_actions.push("retire", "not_useful");
    }

    const { repoKey, repoName } = repoIdentity(effectiveCwd);
    const updated_ms = updatedByTarget.get(record.id) ?? null;

    const item: KnowledgeItem = {
      id: record.id,
      kind: "rules",
      repo_key: repoKey,
      repo_name: repoName,
      title,
      excerpt,
      status,
      tier,
      files: files.slice(0, 3),
      created_ms: record.ts,
      updated_ms,
    };
    const detailObj: KnowledgeDetail = {
      id: record.id,
      kind: "rules",
      repo_key: repoKey,
      repo_name: repoName,
      title,
      body: cleanBody,
      status,
      tier,
      anchor_status: standing.status,
      files,
      symbols,
      citations,
      allowed_actions,
      created_ms: record.ts,
      updated_ms,
    };
    out.push({ item, detail: detailObj });
  }

  out.sort((a, b) => b.item.created_ms - a.item.created_ms || a.item.id.localeCompare(b.item.id));
  return out;
}

function candidateInvariantRoots(
  records: readonly MemoryRecord[],
  fallbackCwd: string,
  repoRoot: string | undefined,
  env: NodeJS.ProcessEnv,
): string[] {
  const candidates: string[] = [];
  if (repoRoot !== undefined) {
    candidates.push(findGitRootInProcess(repoRoot) ?? repoRoot);
  } else {
    const rockyHome = resolveRockyPaths(env).home;
    for (const key of listAllRepoDecisions(rockyHome).keys()) {
      candidates.push(key);
    }
    for (const record of records) {
      if ("cwd" in record && typeof record.cwd === "string" && record.cwd.trim().length > 0) {
        candidates.push(record.cwd);
      }
    }
    candidates.push(fallbackCwd);
  }

  const deduped: string[] = [];
  const seen = new Set<string>();
  for (const dir of candidates) {
    const resolved = findGitRootInProcess(dir) ?? dir;
    const key = canonicalPath(resolved);
    if (key.length === 0 || seen.has(key)) continue;
    seen.add(key);
    deduped.push(resolved);
  }
  return deduped;
}

interface InvariantEntry {
  item: KnowledgeItem;
  detail: KnowledgeDetail;
  anchorStatus: string;
}

function buildInvariantEntries(
  records: readonly MemoryRecord[],
  fallbackCwd: string,
  now: number,
  repoRoot: string | undefined,
  env: NodeJS.ProcessEnv,
): InvariantEntry[] {
  const roots = candidateInvariantRoots(records, fallbackCwd, repoRoot, env);
  const fileCache = new Map<string, CachedFileRead>();
  const out: InvariantEntry[] = [];

  for (const root of roots) {
    const loaded = loadRepoInvariants(root);
    if (loaded === undefined) continue;
    const { repoKey, repoName } = repoIdentity(loaded.root);
    for (const note of loaded.notes) {
      const id = computeInvariantId(repoKey, note);
      const standing = invariantRationale(note, loaded.root, note.guardedBy[0] ?? "", fileCache, now).standing;
      const cleanInv = cleanSingleLine(note.invariant);
      const cleanWhy = note.why !== undefined ? cleanSingleLine(note.why) : undefined;
      const excerptRaw = cleanWhy !== undefined && cleanWhy.length > 0 ? `${cleanInv} — ${cleanWhy}` : cleanInv;

      const bodyLines = [
        `Invariant: ${cleanInv}`,
        `Guarded by: ${note.guardedBy.join(", ")}`,
        ...(cleanWhy !== undefined ? [`Why: ${cleanWhy}`] : []),
        ...(note.witness !== undefined && note.witness.length > 0 ? [`Witness: ${note.witness.join(", ")}`] : []),
        ...(note.promotedFrom !== undefined ? [`Promoted from: ${note.promotedFrom}`] : []),
      ];

      const files = note.guardedBy.map((g) => sanitizeTestimony(g));
      const symbols = (note.witness ?? []).map((w) => sanitizeTestimony(w));
      const title = truncateChars(cleanInv, 100);
      const excerpt = truncateChars(excerptRaw, KNOWLEDGE_EXCERPT_MAX_CHARS);
      const createdMs = note.since !== undefined && !Number.isNaN(Date.parse(note.since))
        ? Date.parse(note.since)
        : 0;

      const item: KnowledgeItem = {
        id,
        kind: "invariants",
        repo_key: repoKey,
        repo_name: repoName,
        title,
        excerpt,
        status: "t0",
        tier: "T0",
        files: files.slice(0, 3),
        created_ms: createdMs,
        updated_ms: null,
      };
      const detailObj: KnowledgeDetail = {
        id,
        kind: "invariants",
        repo_key: repoKey,
        repo_name: repoName,
        title,
        body: cleanBlock(bodyLines.join("\n")),
        status: "t0",
        tier: "T0",
        anchor_status: standing.status,
        files,
        symbols,
        citations: [],
        allowed_actions: [],
        created_ms: createdMs,
        updated_ms: null,
      };
      out.push({ item, detail: detailObj, anchorStatus: standing.status });
    }
  }

  out.sort((a, b) => a.item.repo_name.localeCompare(b.item.repo_name) || a.item.id.localeCompare(b.item.id));
  return out;
}

interface AttemptEntryResult {
  item: KnowledgeItem;
  detail: KnowledgeDetail;
}

function problemFiles(entry: ProblemEntry): string[] {
  const seen = new Set<string>();
  const files: string[] = [];
  for (const attempt of entry.attempts) {
    if (attempt.changes.state === "observed" || attempt.changes.state === "testimony") {
      for (const file of attempt.changes.files) {
        const clean = sanitizeTestimony(file);
        if (clean.length > 0 && !seen.has(clean)) {
          seen.add(clean);
          files.push(clean);
        }
      }
    }
  }
  return files;
}

function buildAttemptEntries(
  records: readonly MemoryRecord[],
  coverage: MemoryCoverage,
  now: number,
  repoRoot: string | undefined,
): AttemptEntryResult[] {
  const problemSet = buildProblems(records, coverage, {
    now,
    ...(repoRoot === undefined ? {} : { cwd: repoRoot }),
  });

  const out: AttemptEntryResult[] = [];
  for (const entry of problemSet.entries) {
    if (!matchesRepoFilter(entry.cwd, repoRoot)) continue;
    const { repoKey, repoName } = repoIdentity(entry.cwd);
    const sigFirst = cleanSingleLine(entry.signature[0] ?? entry.attempts[0]?.cmd ?? entry.problemId);
    const title = truncateChars(sigFirst, 100);
    const lastAttempt = entry.attempts[entry.attempts.length - 1];
    let primaryCmd = lastAttempt !== undefined ? cleanSingleLine(lastAttempt.cmd) : "";
    if (primaryCmd.length === 0) {
      for (let i = entry.attempts.length - 1; i >= 0; i -= 1) {
        const candidate = cleanSingleLine(entry.attempts[i]!.cmd);
        if (candidate.length > 0) {
          primaryCmd = candidate;
          break;
        }
      }
    }
    const status = entry.latestOutcome === "passed" || entry.latestOutcome === "possible_pass"
      ? "passed"
      : "failed";
    const excerpt = truncateChars(
      `${entry.counts.attempts} attempt${entry.counts.attempts === 1 ? "" : "s"} · ${entry.latestOutcome}${primaryCmd.length > 0 ? ` · ${primaryCmd}` : ""}`,
      KNOWLEDGE_EXCERPT_MAX_CHARS,
    );
    const files = problemFiles(entry);

    const signature = entry.signature
      .slice(0, 10)
      .map((sigLine) => cleanSingleLine(sigLine))
      .filter((sigLine) => sigLine.length > 0);

    const totalAttempts = Math.max(entry.counts.attempts, entry.attempts.length);
    const recentAttempts = entry.attempts.slice(-KNOWLEDGE_ATTEMPT_ROWS_MAX);
    const truncatedAttempts = Math.max(0, totalAttempts - recentAttempts.length);
    const attemptRows: KnowledgeAttemptRow[] = recentAttempts.map((attempt) => {
      const cmd = cleanSingleLine(attempt.cmd);
      const sameAsPrimaryCmd = primaryCmd.length > 0 && cmd === primaryCmd;
      let changeFiles: string[] = [];
      let changeMore = 0;
      let cardId: string | undefined;
      if (attempt.changes.state === "observed") {
        const sanitized = attempt.changes.files
          .map((f) => cleanSingleLine(f))
          .filter((f) => f.length > 0);
        changeFiles = sanitized.slice(0, KNOWLEDGE_ATTEMPT_FILES_MAX);
        changeMore = attempt.changes.more + Math.max(0, sanitized.length - changeFiles.length);
        const cleanCardId = cleanSingleLine(attempt.changes.cardId);
        if (cleanCardId.length > 0) cardId = cleanCardId;
      } else if (attempt.changes.state === "testimony") {
        const sanitized = attempt.changes.files
          .map((f) => cleanSingleLine(f))
          .filter((f) => f.length > 0);
        changeFiles = sanitized.slice(0, KNOWLEDGE_ATTEMPT_FILES_MAX);
        changeMore = Math.max(0, sanitized.length - changeFiles.length);
      }
      return {
        failureId: cleanSingleLine(attempt.failureId),
        tsMs: attempt.ts,
        cmd,
        sameAsPrimaryCmd,
        outcome: attempt.outcome,
        changeState: attempt.changes.state,
        changeFiles,
        changeMore,
        ...(cardId !== undefined ? { cardId } : {}),
      };
    });

    const attemptMeta: KnowledgeAttemptMeta = {
      attemptCount: totalAttempts,
      latestOutcome: entry.latestOutcome,
      firstSeenMs: entry.firstSeenTs,
      lastSeenMs: entry.lastSeenTs,
      primaryCmd,
    };

    const attemptGroup: KnowledgeAttemptGroup = {
      problemId: entry.problemId,
      keyStrength: entry.keyStrength,
      primaryCmd,
      signature,
      firstSeenMs: entry.firstSeenTs,
      lastSeenMs: entry.lastSeenTs,
      totalAttempts,
      latestOutcome: entry.latestOutcome,
      truncatedAttempts,
      attempts: attemptRows,
    };

    const bodyLines: string[] = [];
    if (signature.length > 0) {
      bodyLines.push("Signature:");
      for (const sigLine of signature) {
        bodyLines.push(`  ${sigLine}`);
      }
    }
    bodyLines.push(`Attempts (${totalAttempts}):`);
    for (const attempt of entry.attempts) {
      const tsIso = new Date(attempt.ts).toISOString();
      const changeInfo = attempt.changes.state === "unknown"
        ? "changes unknown"
        : attempt.changes.files.map((f) => sanitizeTestimony(f)).join(", ");
      bodyLines.push(`- [${tsIso}] ${cleanSingleLine(attempt.cmd)} -> ${attempt.outcome} (${changeInfo})`);
    }

    const item: KnowledgeItem = {
      id: entry.problemId,
      kind: "attempts",
      repo_key: repoKey,
      repo_name: repoName,
      title,
      excerpt,
      status,
      tier: null,
      files: files.slice(0, 3),
      created_ms: entry.firstSeenTs,
      updated_ms: entry.lastSeenTs,
      attemptMeta,
    };
    const detailObj: KnowledgeDetail = {
      id: entry.problemId,
      kind: "attempts",
      repo_key: repoKey,
      repo_name: repoName,
      title,
      body: cleanBlock(bodyLines.join("\n")),
      status,
      tier: null,
      anchor_status: null,
      files,
      symbols: [],
      citations: [],
      allowed_actions: [],
      created_ms: entry.firstSeenTs,
      updated_ms: entry.lastSeenTs,
      attemptGroup,
    };
    out.push({ item, detail: detailObj });
  }

  out.sort((a, b) => (b.item.updated_ms ?? b.item.created_ms) - (a.item.updated_ms ?? a.item.created_ms) || a.item.id.localeCompare(b.item.id));
  return out;
}

interface MemoryEntryResult {
  item: KnowledgeItem;
  detail: KnowledgeDetail;
}

function recordToMemoryEntry(
  record: FailureRecord | FixRecord | TripleRecord | NoteRecord | ExplainRecord,
): MemoryEntryResult {
  const { repoKey, repoName } = repoIdentity(record.cwd);

  if (record.kind === "failure") {
    const cmd = cleanSingleLine(record.cmd);
    const sig = record.signature.map((s) => sanitizeTestimony(s)).join("\n");
    const excerptSrc = cleanSingleLine(record.signature[0] ?? record.excerpt ?? cmd);
    const status = record.resolvedBy !== undefined ? "active" : "failed";
    const body = [
      `Command: ${cmd} (exit ${record.exitCode})`,
      `Fingerprint: ${record.fingerprint}`,
      ...(sig.length > 0 ? ["Signature:", sig] : []),
      ...(record.excerpt.length > 0 ? ["Excerpt:", sanitizeMultilineBlock(record.excerpt)] : []),
    ].join("\n");
    return {
      item: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(cmd || record.id, 100),
        excerpt: truncateChars(excerptSrc, KNOWLEDGE_EXCERPT_MAX_CHARS),
        status,
        tier: null,
        files: [],
        created_ms: record.ts,
        updated_ms: null,
      },
      detail: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(cmd || record.id, 100),
        body: cleanBlock(body),
        status,
        tier: null,
        anchor_status: null,
        files: [],
        symbols: [],
        citations: [],
        allowed_actions: [],
        created_ms: record.ts,
        updated_ms: null,
      },
    };
  }

  if (record.kind === "fix") {
    const cmd = cleanSingleLine(record.cmd);
    const linked = record.failureIds.join(", ");
    const body = [
      `Fix command: ${cmd}`,
      ...(linked.length > 0 ? [`Resolved failures: ${linked}`] : []),
    ].join("\n");
    return {
      item: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(cmd || record.id, 100),
        excerpt: truncateChars(linked.length > 0 ? `Fix for ${linked}` : cmd, KNOWLEDGE_EXCERPT_MAX_CHARS),
        status: "passed",
        tier: null,
        files: [],
        created_ms: record.ts,
        updated_ms: null,
      },
      detail: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(cmd || record.id, 100),
        body: cleanBlock(body),
        status: "passed",
        tier: null,
        anchor_status: null,
        files: [],
        symbols: [],
        citations: [],
        allowed_actions: [],
        created_ms: record.ts,
        updated_ms: null,
      },
    };
  }

  if (record.kind === "triple") {
    const bound = boundTripleRecord(record);
    const files = bound.mechanism.files.map((f) => sanitizeTestimony(f.path)).filter((p) => p.length > 0);
    const intent = cleanSingleLine(bound.intent?.text ?? "");
    const rationale = cleanSingleLine(bound.rationale?.text ?? "");
    const title = truncateChars(intent || files[0] || record.id, 100);
    const excerpt = truncateChars(rationale || intent || files.join(", "), KNOWLEDGE_EXCERPT_MAX_CHARS);
    const body = [
      ...(intent.length > 0 ? [`Intent: ${intent}`] : []),
      ...(rationale.length > 0 ? [`Rationale: ${rationale}`] : []),
      ...(files.length > 0 ? [`Files: ${files.join(", ")}`] : []),
    ].join("\n");
    return {
      item: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title,
        excerpt,
        status: "active",
        tier: null,
        files: files.slice(0, 3),
        created_ms: record.ts,
        updated_ms: null,
      },
      detail: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title,
        body: cleanBlock(body),
        status: "active",
        tier: null,
        anchor_status: null,
        files,
        symbols: [],
        citations: [],
        allowed_actions: [],
        created_ms: record.ts,
        updated_ms: null,
      },
    };
  }

  if (record.kind === "note") {
    const file = sanitizeTestimony(record.file);
    const subject = cleanSingleLine(record.subject);
    const answer = cleanSingleLine(record.answer);
    const body = [
      `File: ${file}:${record.line}`,
      `Subject: ${subject}`,
      `Answer: ${sanitizeMultilineBlock(record.answer)}`,
    ].join("\n");
    return {
      item: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(subject || file || record.id, 100),
        excerpt: truncateChars(answer || subject, KNOWLEDGE_EXCERPT_MAX_CHARS),
        status: "active",
        tier: null,
        files: file.length > 0 ? [file] : [],
        created_ms: record.ts,
        updated_ms: null,
      },
      detail: {
        id: record.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: truncateChars(subject || file || record.id, 100),
        body: cleanBlock(body),
        status: "active",
        tier: null,
        anchor_status: null,
        files: file.length > 0 ? [file] : [],
        symbols: [],
        citations: [],
        allowed_actions: [],
        created_ms: record.ts,
        updated_ms: null,
      },
    };
  }

  // explain
  const file = sanitizeTestimony(record.path);
  const business = cleanSingleLine(record.business);
  const code = cleanSingleLine(record.code);
  const body = [
    `Path: ${file}`,
    ...(business.length > 0 ? [`Business: ${business}`] : []),
    ...(code.length > 0 ? [`Code: ${code}`] : []),
  ].join("\n");
  return {
    item: {
      id: record.id,
      kind: "memory",
      repo_key: repoKey,
      repo_name: repoName,
      title: truncateChars(file || record.id, 100),
      excerpt: truncateChars(business || code, KNOWLEDGE_EXCERPT_MAX_CHARS),
      status: "active",
      tier: null,
      files: file.length > 0 ? [file] : [],
      created_ms: record.ts,
      updated_ms: null,
    },
    detail: {
      id: record.id,
      kind: "memory",
      repo_key: repoKey,
      repo_name: repoName,
      title: truncateChars(file || record.id, 100),
      body: cleanBlock(body),
      status: "active",
      tier: null,
      anchor_status: null,
      files: file.length > 0 ? [file] : [],
      symbols: [],
      citations: [],
      allowed_actions: [],
      created_ms: record.ts,
      updated_ms: null,
    },
  };
}

function buildMemoryEntries(
  records: readonly MemoryRecord[],
  now: number,
  repoRoot: string | undefined,
): MemoryEntryResult[] {
  const seen = new Set<string>();
  const out: MemoryEntryResult[] = [];
  for (const record of records) {
    if (
      record.kind !== "failure"
      && record.kind !== "fix"
      && record.kind !== "triple"
      && record.kind !== "note"
      && record.kind !== "explain"
    ) {
      continue;
    }
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    if (!isOperationalMemoryRecord(record, now)) continue;
    if (!matchesRepoFilter(record.cwd, repoRoot)) continue;
    out.push(recordToMemoryEntry(record));
  }
  out.sort((a, b) => b.item.created_ms - a.item.created_ms || a.item.id.localeCompare(b.item.id));
  return out;
}

function filterRuleStatus(status: string, filter: KnowledgeStatusFilter): boolean {
  if (filter === "all") return true;
  return status === filter;
}

function filterInvariantStatus(anchorStatus: string, filter: KnowledgeStatusFilter): boolean {
  if (filter === "all" || filter === "active") return true;
  if (filter === "stale") return anchorStatus === "stale" || anchorStatus === "drifted";
  return false;
}

function filterAttemptStatus(status: string, filter: KnowledgeStatusFilter): boolean {
  if (filter === "all") return true;
  if (filter === "active") return status === "passed";
  if (filter === "needs_review") return status === "failed";
  return false;
}

function filterMemoryStatus(status: string, filter: KnowledgeStatusFilter): boolean {
  if (filter === "all") return true;
  if (filter === "active") return status === "active" || status === "passed";
  if (filter === "needs_review") return status === "failed";
  return false;
}

function loadKnowledgeMemory(
  env: NodeJS.ProcessEnv,
  now: number,
  injectedRecords: readonly MemoryRecord[] | undefined,
): { records: readonly MemoryRecord[]; coverage: MemoryCoverage } {
  if (injectedRecords !== undefined) {
    return {
      records: injectedRecords,
      coverage: {
        version: 1,
        scanned: injectedRecords.length,
        skipped: 0,
        truncated: 0,
        bytesScanned: 0,
        bytesTotal: 0,
        complete: true,
      },
    };
  }
  const loaded = loadMemoryChecked(resolveRockyPaths(env).memory, now);
  return { records: loaded.records, coverage: loaded.coverage };
}

export function queryKnowledgeList(
  opts: {
    kind: KnowledgeKind;
    repo?: string;
    status?: KnowledgeStatusFilter;
    search?: string;
    cursor?: number;
    limit?: number;
  },
  deps: KnowledgeCommandDeps = {},
): KnowledgeListResult {
  const env = deps.env ?? process.env;
  const fallbackCwd = deps.cwd ?? process.cwd();
  const now = deps.now ?? Date.now();
  const { records, coverage } = loadKnowledgeMemory(env, now, deps.records);
  const statusFilter = opts.status ?? "all";
  const limit = Math.min(Math.max(1, Math.floor(opts.limit ?? KNOWLEDGE_LIMIT_DEFAULT)), KNOWLEDGE_LIMIT_MAX);
  const offset = Math.max(0, Math.floor(opts.cursor ?? 0));

  let items: KnowledgeItem[];
  if (opts.kind === "rules") {
    items = buildRuleEntries(records, fallbackCwd, now, opts.repo)
      .filter(({ item }) => filterRuleStatus(item.status, statusFilter))
      .filter(({ item, detail: d }) => matchesSearch(opts.search, [item.id, item.title, d.body, ...d.files, ...d.symbols]))
      .map(({ item }) => item);
  } else if (opts.kind === "invariants") {
    items = buildInvariantEntries(records, fallbackCwd, now, opts.repo, env)
      .filter(({ anchorStatus }) => filterInvariantStatus(anchorStatus, statusFilter))
      .filter(({ item, detail: d }) => matchesSearch(opts.search, [item.id, item.title, d.body, ...d.files, ...d.symbols]))
      .map(({ item }) => item);
  } else if (opts.kind === "attempts") {
    items = buildAttemptEntries(records, coverage, now, opts.repo)
      .filter(({ item }) => filterAttemptStatus(item.status, statusFilter))
      .filter(({ item, detail: d }) => matchesSearch(opts.search, [item.id, item.title, d.body, ...d.files]))
      .map(({ item }) => item);
  } else {
    items = buildMemoryEntries(records, now, opts.repo)
      .filter(({ item }) => filterMemoryStatus(item.status, statusFilter))
      .filter(({ item, detail: d }) => matchesSearch(opts.search, [item.id, item.title, d.body, ...d.files]))
      .map(({ item }) => item);
  }

  const page = items.slice(offset, offset + limit);
  const nextOffset = offset + page.length;
  return {
    items: page,
    totalEstimate: items.length,
    nextCursor: nextOffset < items.length ? String(nextOffset) : null,
  };
}

export function queryKnowledgeDetail(
  opts: {
    kind: KnowledgeKind;
    id: string;
    repo?: string;
  },
  deps: KnowledgeCommandDeps = {},
): KnowledgeDetail | undefined {
  const env = deps.env ?? process.env;
  const fallbackCwd = deps.cwd ?? process.cwd();
  const now = deps.now ?? Date.now();
  const { records, coverage } = loadKnowledgeMemory(env, now, deps.records);

  if (opts.kind === "rules") {
    return buildRuleEntries(records, fallbackCwd, now, opts.repo).find((e) => e.item.id === opts.id)?.detail;
  }
  if (opts.kind === "invariants") {
    return buildInvariantEntries(records, fallbackCwd, now, opts.repo, env).find((e) => e.item.id === opts.id)?.detail;
  }
  if (opts.kind === "attempts") {
    return buildAttemptEntries(records, coverage, now, opts.repo).find((e) => e.item.id === opts.id)?.detail;
  }
  return buildMemoryEntries(records, now, opts.repo).find((e) => e.item.id === opts.id)?.detail;
}

interface ParsedListArgs {
  kind: KnowledgeKind;
  repo?: string;
  status: KnowledgeStatusFilter;
  search?: string;
  cursor: number;
  limit: number;
}

interface ParsedDetailArgs {
  kind: KnowledgeKind;
  id: string;
  repo?: string;
}

function parseListArgs(args: readonly string[]): ParsedListArgs {
  let kind: KnowledgeKind | undefined;
  let repo: string | undefined;
  let status: KnowledgeStatusFilter = "all";
  let search: string | undefined;
  let cursor = 0;
  let limit = KNOWLEDGE_LIMIT_DEFAULT;
  let json = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    if (arg === "--json") {
      if (json) throw new Error("repeated option: --json");
      json = true;
      continue;
    }
    if (arg === "--kind") {
      const val = args[i + 1];
      if (val === undefined || !VALID_KINDS.has(val)) {
        throw new Error("--kind must be one of rules, invariants, attempts, memory");
      }
      kind = val as KnowledgeKind;
      i += 1;
      continue;
    }
    if (arg === "--repo") {
      const val = args[i + 1];
      if (val === undefined || val.length === 0 || val.startsWith("--")) {
        throw new Error("--repo requires a repository path");
      }
      repo = val;
      i += 1;
      continue;
    }
    if (arg === "--status") {
      const val = args[i + 1];
      if (val === undefined || !VALID_STATUSES.has(val)) {
        throw new Error("--status must be one of all, active, needs_review, stale, retired");
      }
      status = val as KnowledgeStatusFilter;
      i += 1;
      continue;
    }
    if (arg === "--search") {
      const val = args[i + 1];
      if (val === undefined) throw new Error("--search requires a query");
      search = val;
      i += 1;
      continue;
    }
    if (arg === "--cursor") {
      const val = args[i + 1];
      if (val === undefined || !/^\d+$/u.test(val)) {
        throw new Error("--cursor must be a non-negative integer offset");
      }
      cursor = Number(val);
      i += 1;
      continue;
    }
    if (arg === "--limit") {
      const val = args[i + 1];
      if (val === undefined || !/^\d+$/u.test(val)) {
        throw new Error(`--limit must be an integer between 1 and ${KNOWLEDGE_LIMIT_MAX}`);
      }
      const parsed = Number(val);
      if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > KNOWLEDGE_LIMIT_MAX) {
        throw new Error(`--limit must be an integer between 1 and ${KNOWLEDGE_LIMIT_MAX}`);
      }
      limit = parsed;
      i += 1;
      continue;
    }
    throw new Error(`unknown argument: ${arg}`);
  }

  if (kind === undefined) throw new Error("--kind is required");
  if (!json) throw new Error("--json is required");
  return {
    kind,
    ...(repo === undefined ? {} : { repo }),
    status,
    ...(search === undefined ? {} : { search }),
    cursor,
    limit,
  };
}

function parseDetailArgs(args: readonly string[]): ParsedDetailArgs {
  let kind: KnowledgeKind | undefined;
  let id: string | undefined;
  let repo: string | undefined;
  let json = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    if (arg === "--json") {
      if (json) throw new Error("repeated option: --json");
      json = true;
      continue;
    }
    if (arg === "--kind") {
      const val = args[i + 1];
      if (val === undefined || !VALID_KINDS.has(val)) {
        throw new Error("--kind must be one of rules, invariants, attempts, memory");
      }
      kind = val as KnowledgeKind;
      i += 1;
      continue;
    }
    if (arg === "--id") {
      const val = args[i + 1];
      if (val === undefined || val.length === 0 || val.startsWith("--")) {
        throw new Error("--id requires an item identifier");
      }
      id = val;
      i += 1;
      continue;
    }
    if (arg === "--repo") {
      const val = args[i + 1];
      if (val === undefined || val.length === 0 || val.startsWith("--")) {
        throw new Error("--repo requires a repository path");
      }
      repo = val;
      i += 1;
      continue;
    }
    throw new Error(`unknown argument: ${arg}`);
  }

  if (kind === undefined) throw new Error("--kind is required");
  if (id === undefined) throw new Error("--id is required");
  if (!json) throw new Error("--json is required");
  return {
    kind,
    id,
    ...(repo === undefined ? {} : { repo }),
  };
}

/** `rocky knowledge list|detail ... --json`. */
export async function knowledgeCommand(
  argv: readonly string[],
  deps: KnowledgeCommandDeps = {},
): Promise<number> {
  const out = deps.out ?? ((line: string) => console.log(line));
  const [subcommand, ...args] = argv;

  if (subcommand === "list") {
    let parsed: ParsedListArgs;
    try {
      parsed = parseListArgs(args);
    } catch (error) {
      say(error instanceof Error ? error.message : "Invalid arguments.");
      detail(LIST_USAGE);
      return 2;
    }
    try {
      const result = queryKnowledgeList(parsed, deps);
      out(JSON.stringify(result));
      return 0;
    } catch (error) {
      say(error instanceof Error ? error.message : "Could not list knowledge items.");
      return 1;
    }
  }

  if (subcommand === "detail") {
    let parsed: ParsedDetailArgs;
    try {
      parsed = parseDetailArgs(args);
    } catch (error) {
      say(error instanceof Error ? error.message : "Invalid arguments.");
      detail(DETAIL_USAGE);
      return 2;
    }
    try {
      const item = queryKnowledgeDetail(parsed, deps);
      if (item === undefined) {
        say(`Knowledge item "${parsed.id}" was not found.`);
        return 1;
      }
      out(JSON.stringify({ detail: item }));
      return 0;
    } catch (error) {
      say(error instanceof Error ? error.message : "Could not load knowledge detail.");
      return 1;
    }
  }

  say("The knowledge command needs list or detail.");
  detail(LIST_USAGE);
  detail(DETAIL_USAGE);
  return 2;
}
