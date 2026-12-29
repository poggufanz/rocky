import { Buffer } from "node:buffer";
import { homedir } from "node:os";
import type { AttemptOutcome } from "../core/attempts.js";
import type { Exposure } from "../core/config-read.js";
import { safeOpaqueIdentifier } from "../core/mcp-write-input.js";
import { boundTripleRecord, canonicalPath, isBoundedLinkBasis, isConfirmableLinkBasis, isSafeNonNegativeInteger, isSafeRepoRelativePath, isTripleAgent, MAX_TRIPLE_FILES, RATIONALE_SOURCE_PATTERN } from "../core/memory-read.js";
import type { FailureOrigin, FailureRecord, FixRecord, LinkConfidence, MemoryRecord, RationaleRecord, TripleRecord } from "../core/memory-read.js";
import { hasCanonicalKnowledgeProof } from "../core/memory-query.js";
import type { KnowledgeSearchHit, RecallHit, RecentFailureHit, WhyFilePossible } from "../core/memory-query.js";
import type { ExplainRecord } from "../core/memory-read.js";
import type { AnchorStatus, LifecycleState, RationaleEvidence, RationaleStanding, RationaleTier } from "../core/anchor-status.js";
import type { FileRationaleEntry, FileRelation, RelatedRationaleEntry, RepoInvariantIndexEntry } from "../core/dictionary.js";
import { redactSecretsAtBoundary, replaceAnsiAndControls, stripInvisibleControls } from "../core/redact.js";
import { configuredRockyHome } from "../core/state-paths.js";
import { classifyPrompt, promptTitle, type PromptKind } from "../desk/card-text.js";
import type { CardsForFile, CardsReadCoverage } from "../desk/cards-read.js";

export { safeOpaqueIdentifier };

export const MAX_FIELD_BYTES = 16 * 1024;
export const MAX_RESPONSE_BYTES = 512 * 1024;
/** Keep forged direct projections bounded while preserving the documented 20k probe. */
const MAX_KNOWLEDGE_FILE_INPUTS = 20_000;
export const MAX_KNOWLEDGE_HIT_INPUTS = 20_000;
const MAX_NESTED_ITEMS = 256;
const MAX_NESTED_BYTES = 64 * 1024;
/** Bound provider traversal even when response capping has already omitted items. */
const PROJECTION_WORK_ITEM_BYTES = Math.max(256, Math.floor(MAX_RESPONSE_BYTES / 2_048));
const PROJECTION_WORK_BUDGET_BYTES = MAX_RESPONSE_BYTES * 2;

export function isRecallCandidateId(value: unknown): value is string {
  if (typeof value !== "string") return false;
  const match = /^c([1-9]\d*)$/u.exec(value);
  if (match === null) return false;
  const index = Number(match[1]);
  return Number.isSafeInteger(index) && index <= MAX_KNOWLEDGE_HIT_INPUTS;
}

export function validateRecallCandidateIds(value: unknown, expectedLength?: number): string[] | undefined {
  try {
    if (!Array.isArray(value) || value.length > MAX_KNOWLEDGE_HIT_INPUTS) return undefined;
    if (expectedLength !== undefined &&
      (!Number.isSafeInteger(expectedLength) || expectedLength < 0 || expectedLength > MAX_KNOWLEDGE_HIT_INPUTS ||
        value.length !== expectedLength)) return undefined;
    const ids: string[] = [];
    const seen = new Set<string>();
    for (let index = 0; index < value.length; index += 1) {
      const candidateId = value[index];
      if (!isRecallCandidateId(candidateId) || seen.has(candidateId)) return undefined;
      seen.add(candidateId);
      ids.push(candidateId);
    }
    return ids;
  } catch {
    return undefined;
  }
}

export function recallCandidateIdsForLength(length: unknown): string[] | undefined {
  if (!Number.isSafeInteger(length) || (length as number) < 0 || (length as number) > MAX_KNOWLEDGE_HIT_INPUTS) return undefined;
  const ids = Array.from({ length: length as number }, (_, index) => `c${index + 1}`);
  return validateRecallCandidateIds(ids, length as number);
}

function projectionWorkBytes(value: unknown): number {
  let bytes = PROJECTION_WORK_ITEM_BYTES;
  const addString = (candidate: unknown): void => {
    if (typeof candidate !== "string" || bytes >= PROJECTION_WORK_BUDGET_BYTES) return;
    try {
      bytes = Math.min(PROJECTION_WORK_BUDGET_BYTES, bytes + Math.min(MAX_FIELD_BYTES * 2, Buffer.byteLength(candidate, "utf8")));
    } catch {
      bytes = Math.min(PROJECTION_WORK_BUDGET_BYTES, bytes + PROJECTION_WORK_ITEM_BYTES);
    }
  };
  const addArray = (candidate: unknown): void => {
    if (!Array.isArray(candidate)) return;
    let length = 0;
    try { length = candidate.length; } catch { bytes = PROJECTION_WORK_BUDGET_BYTES; return; }
    const bound = Math.min(length, MAX_NESTED_ITEMS);
    for (let index = 0; index < bound && bytes < PROJECTION_WORK_BUDGET_BYTES; index += 1) {
      try { addString(candidate[index]); } catch { bytes = PROJECTION_WORK_BUDGET_BYTES; return; }
    }
    if (length > bound) bytes = Math.min(PROJECTION_WORK_BUDGET_BYTES, bytes + MAX_FIELD_BYTES);
  };
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return bytes;
    const source = value as Record<string, unknown>;
    addString(source.id);
    addString(source.snippet);
    addString(source.source);
    addArray(source.filesCovered);
    const failure = source.failure;
    if (typeof failure === "object" && failure !== null && !Array.isArray(failure)) {
      const record = failure as Record<string, unknown>;
      addString(record.id);
      addString(record.cwd);
      addString(record.cmd);
      addString(record.fingerprint);
      addString(record.excerpt);
      addArray(record.signature);
    }
    const fix = source.fix;
    if (typeof fix === "object" && fix !== null && !Array.isArray(fix)) {
      const record = fix as Record<string, unknown>;
      addString(record.id);
      addString(record.cwd);
      addString(record.cmd);
      addArray(record.failureIds);
    }
  } catch {
    return Math.min(PROJECTION_WORK_BUDGET_BYTES, bytes + PROJECTION_WORK_ITEM_BYTES);
  }
  return bytes;
}

export interface ProjectedRecallHit {
  candidateId: string;
  fingerprint: string;
  timestamp: number;
  exitCode: number;
  origin: FailureOrigin;
  signature: readonly string[];
  hasFix: boolean;
  command: string;
  fixCommand?: string;
  cwd?: string;
  excerpt?: string;
  rawRecord?: { failure: FailureRecord; fix?: FixRecord };
  truncatedFields: readonly string[];
  attemptsSummary?: {
    attempts: number;
    passed: number;
    sameFailure: number;
    differentFailure: number;
    possiblePass: number;
    latestOutcome: AttemptOutcome;
  };
}

export interface ProjectedRecallResponse {
  exposure: Exposure;
  items: readonly ProjectedRecallHit[];
  truncated: boolean;
}

export interface ProjectedRecentResponse {
  exposure: Exposure;
  items: readonly ProjectedRecallHit[];
  truncated: boolean;
}

export interface ProjectedTriple {
  id: string;
  timestamp: number;
  agent: TripleRecord["agent"];
  source: "agent-hook";
  intent?: string;
  rationale?: { text: string; tags: readonly string[] };
  files: readonly {
    path: string;
    plusMinus: [number, number];
    props: readonly string[];
    excerpt?: string;
    provenance?: "tool-observed" | "git-diff-inferred" | "unknown";
  }[];
  filesCovered: readonly string[];
  truncatedFiles: number;
  complete: boolean;
  baseline?: "captured" | "unknown";
  coverageStatus?: "complete" | "truncated" | "unknown";
  cwd?: string;
  head?: string;
  commit?: string;
  diff?: string;
  truncatedFields: readonly string[];
}

export interface ProjectedLifecycleState {
  retired: boolean;
  accepted: boolean;
  promoted: boolean;
  supersededBy?: string;
}

export interface ProjectedKnowledgeHit {
  id: string;
  ts: number;
  kind: "failure" | "fix" | "triple" | "note" | "rationale" | "explain";
  snippet: string;
  score: number;
  agent?: TripleRecord["agent"];
  source?: string;
  filesCovered?: readonly string[];
  truncatedFiles?: number;
  complete?: boolean;
  coverageStatus?: "complete" | "truncated" | "unknown";
  /** Rationale hits only, derived at read time by `searchKnowledgeWithStanding`. */
  tier?: RationaleTier;
  anchorStatus?: AnchorStatus;
  evidence?: RationaleEvidence;
  lifecycle?: ProjectedLifecycleState;
  exclusiveWarning?: true;
  attribution?: RationaleAttribution;
  /** Repo-invariant hits only: the invariant's declared `Id:`. */
  invariantId?: string;
  truncatedFields: readonly string[];
}

export interface ProjectedKnowledgeResponse {
  exposure: Exposure;
  items: readonly ProjectedKnowledgeHit[];
  truncated: boolean;
}

export type KnowledgeIdProjector = (value: string) => string | undefined;

export interface ProjectedWhyPossible {
  id: string;
  ts: number;
  source: "agent-hook";
  reason: "path_may_be_omitted";
}

type SourceHit = Pick<RecallHit, "failure" | "fix"> | Pick<RecentFailureHit, "failure" | "fix">;
export type Truncation = { fields: string[] };

export function strictestExposure(a: Exposure, b: Exposure): Exposure {
  return a === "raw" && b === "raw" ? "raw" : "sanitized";
}

export function normalizeOutputText(value: string): string {
  return stripInvisibleControls(replaceAnsiAndControls(value, "", " "))
    .replace(/\s+/g, " ")
    .trim();
}

export function truncateUtf8(value: string, maxBytes: number): { value: string; truncated: boolean } {
  if (Buffer.byteLength(value, "utf8") <= maxBytes) return { value, truncated: false };
  const output: string[] = [];
  let bytes = 0;
  for (const character of value) {
    const characterBytes = Buffer.byteLength(character, "utf8");
    if (bytes + characterBytes > maxBytes) break;
    output.push(character);
    bytes += characterBytes;
  }
  return { value: output.join(""), truncated: true };
}

function redactNonEntropy(value: string, rockyHome = configuredRockyHome(process.env) ?? homedir()): string {
  let output = normalizeOutputText(redactSecretsAtBoundary(value))
    .replace(/\[redacted (?!ambiguous continuation\])[^\]]+\]/g, "[redacted]");
  const home = normalizeOutputText(rockyHome);
  if (home) output = output.replaceAll(home, "[redacted]");

  return output
    .replace(/\b(?:https?|ftp):\/\/[^\s'"`]+/gi, "[redacted]")
    .replace(/(["'])(?:\/[^\r\n]*?|[A-Za-z]:\\[^\r\n]*?|\\\\[^\r\n]*?)\1/g, "[redacted]")
    .replace(/\\\\[^\\\s]+\\[^\s'"`]+/g, "[redacted]")
    .replace(/(?<![A-Za-z0-9])\/(?:[^\s'"`]+)/g, "[redacted]")
    .replace(/\b[A-Za-z]:\\(?:[^\s'"`\\]+\\)*[^\s'"`]*/g, "[redacted]")
    .replace(/\b(Bearer)\s+(?:"[^"]*"|'[^']*'|\S+)/gi, "$1 [redacted]")
    .replace(/\b(authorization|proxy-authorization)\s*:\s*(?:(?:Basic|Bearer|Token)\s+)?(?:"[^"]*"|'[^']*'|\S+)/gi, "$1: [redacted]")
    .replace(/(^|[^A-Za-z0-9_])([A-Za-z0-9_]*(?:key|token|secret|password|passwd|authorization|credential)[A-Za-z0-9_]*)\s*=\s*(?:"[^"]*"|'[^']*'|\S+)/gi, "$1$2=[redacted]")
    .replace(/(--[A-Za-z0-9_-]*(?:key|token|secret|password|passwd|authorization|auth|credential)[A-Za-z0-9_-]*|-[pkt])(?:=(?:"[^"]*"|'[^']*'|\S+)|\s+(?:"[^"]*"|'[^']*'|\S+))/gi, "$1 [redacted]")
    .replace(/\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16})\b/g, "[redacted]");
}

export function redactText(value: string, rockyHome = configuredRockyHome(process.env) ?? homedir()): string {
  return redactHighEntropy(redactNonEntropy(value, rockyHome));
}

function redactHighEntropy(value: string): string {
  // `=` is deliberately absent from the lookbehind. Keeping it there meant a
  // long token sitting immediately after `=` was skipped by the entropy
  // fallback — precisely the shape a leaked credential takes — so any key name
  // the named-key rule above does not recognise leaked in full.
  return value.replace(/(?<![A-Za-z0-9+/_-])[A-Za-z0-9+/_-]{32,}={0,2}(?![A-Za-z0-9+/_=-])/g, "[redacted]");
}

/**
 * Redacts structurally validated repo-relative path fields without letting the
 * cross-slash high-entropy rule collapse normal multi-segment paths such as
 * `packages/core/router/router-execution-context.ts` into `[redacted].ts`.
 * Every individual segment still passes `redactHighEntropy`, and non-path
 * strings fall back to full `redactText`.
 */
function redactRelativePath(value: string, rockyHome = configuredRockyHome(process.env) ?? homedir()): string {
  if (!isSafeRepoRelativePath(value) || /[\s='"`]/u.test(value)) {
    return redactText(value, rockyHome);
  }
  const nonEntropy = redactNonEntropy(value, rockyHome);
  return nonEntropy.split("/").map((segment) => redactHighEntropy(segment)).join("/");
}

function boundProjectionInput(value: string): string {
  return value.length > MAX_FIELD_BYTES * 2 ? value.slice(0, MAX_FIELD_BYTES * 2) : value;
}

export function projectText(value: string, exposure: Exposure, path: string, truncation: Truncation): string {
  const boundedInput = boundProjectionInput(value);
  if (boundedInput.length !== value.length) truncation.fields.push(path);
  const normalized = exposure === "sanitized" ? redactText(boundedInput) : normalizeOutputText(boundedInput);
  const clipped = truncateUtf8(normalized, MAX_FIELD_BYTES);
  if (clipped.truncated) truncation.fields.push(path);
  return clipped.value;
}

function projectRelativePath(value: string, exposure: Exposure, path: string, truncation: Truncation): string {
  const boundedInput = boundProjectionInput(value);
  if (boundedInput.length !== value.length) truncation.fields.push(path);
  const normalized = exposure === "sanitized" ? redactRelativePath(boundedInput) : normalizeOutputText(boundedInput);
  const clipped = truncateUtf8(normalized, MAX_FIELD_BYTES);
  if (clipped.truncated) truncation.fields.push(path);
  return clipped.value;
}

function projectRelativePathArray(
  values: readonly string[],
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string[] {
  let wasTruncated = false;
  const output: string[] = [];
  let bytes = 0;
  try {
    const length = Number.isSafeInteger(values.length) && values.length >= 0 ? values.length : 0;
    const bound = Math.min(length, MAX_NESTED_ITEMS);
    if (length > bound) wasTruncated = true;
    for (let index = 0; index < bound; index += 1) {
      const value = values[index];
      if (typeof value !== "string") {
        wasTruncated = true;
        continue;
      }
      const boundedValue = boundProjectionInput(value);
      if (boundedValue.length !== value.length) wasTruncated = true;
      const normalized = exposure === "sanitized" ? redactRelativePath(boundedValue) : normalizeOutputText(boundedValue);
      const clipped = truncateUtf8(normalized, MAX_FIELD_BYTES);
      if (clipped.truncated) wasTruncated = true;
      const itemBytes = Buffer.byteLength(clipped.value, "utf8");
      if (bytes + itemBytes > MAX_NESTED_BYTES) {
        wasTruncated = true;
        break;
      }
      bytes += itemBytes;
      output.push(clipped.value);
    }
  } catch {
    wasTruncated = true;
  }
  if (wasTruncated) truncation.fields.push(path);
  return output;
}

function projectSignature(
  signature: readonly string[],
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string[] {
  const normalized: string[] = [];
  let bytes = 0;
  let boundedLength = 0;
  let sourceLength = 0;
  try {
    const length = Number.isSafeInteger(signature.length) && signature.length >= 0 ? signature.length : 0;
    sourceLength = length;
    const bound = Math.min(length, MAX_NESTED_ITEMS);
    if (length > bound) truncation.fields.push(path);
    for (let index = 0; index < bound; index += 1) {
      const line = signature[index];
      if (typeof line !== "string") {
        truncation.fields.push(path);
        continue;
      }
      const boundedLine = boundProjectionInput(line);
      if (boundedLine.length !== line.length) truncation.fields.push(path);
      const normalizedLine = exposure === "sanitized" ? redactText(boundedLine) : normalizeOutputText(boundedLine);
      const lineBytes = Buffer.byteLength(normalizedLine, "utf8");
      if (bytes + lineBytes > MAX_NESTED_BYTES) {
        truncation.fields.push(path);
        break;
      }
      bytes += lineBytes;
      normalized.push(normalizedLine);
      boundedLength += 1;
    }
  } catch {
    truncation.fields.push(path);
  }
  if (sourceLength > boundedLength) truncation.fields.push(path);
  if (normalized.length === 0) return [];
  const clipped = truncateUtf8(normalized.join("\n"), MAX_FIELD_BYTES);
  if (clipped.truncated) truncation.fields.push(path);
  return clipped.value.split("\n");
}

function projectStringArray(
  values: readonly string[],
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string[] {
  let wasTruncated = false;
  const output: string[] = [];
  let bytes = 0;
  try {
    const length = Number.isSafeInteger(values.length) && values.length >= 0 ? values.length : 0;
    const bound = Math.min(length, MAX_NESTED_ITEMS);
    if (length > bound) wasTruncated = true;
    for (let index = 0; index < bound; index += 1) {
      const value = values[index];
      if (typeof value !== "string") {
        wasTruncated = true;
        continue;
      }
      const boundedValue = boundProjectionInput(value);
      if (boundedValue.length !== value.length) wasTruncated = true;
      const normalized = exposure === "sanitized" ? redactText(boundedValue) : normalizeOutputText(boundedValue);
      const clipped = truncateUtf8(normalized, MAX_FIELD_BYTES);
      if (clipped.truncated) wasTruncated = true;
      const itemBytes = Buffer.byteLength(clipped.value, "utf8");
      if (bytes + itemBytes > MAX_NESTED_BYTES) {
        wasTruncated = true;
        break;
      }
      bytes += itemBytes;
      output.push(clipped.value);
    }
  } catch {
    wasTruncated = true;
  }
  if (wasTruncated) truncation.fields.push(path);
  return output;
}

export function projectOpaqueId(value: string, path: string, truncation: Truncation, sanitize = false): string {
  const boundedInput = boundProjectionInput(value);
  if (boundedInput.length !== value.length) truncation.fields.push(path);
  const safe = sanitize && safeOpaqueIdentifier(boundedInput)
    ? boundedInput
    : sanitize ? "[redacted]" : normalizeOutputText(boundedInput);
  const clipped = truncateUtf8(safe, MAX_FIELD_BYTES);
  if (clipped.truncated) truncation.fields.push(path);
  return clipped.value;
}

function projectOpaqueIds(values: readonly string[], path: string, truncation: Truncation, sanitize = false): string[] {
  let wasTruncated = false;
  const output: string[] = [];
  let bytes = 0;
  try {
    const length = Number.isSafeInteger(values.length) && values.length >= 0 ? values.length : 0;
    const bounded = Math.min(length, MAX_NESTED_ITEMS);
    if (length > bounded) wasTruncated = true;
    for (let index = 0; index < bounded; index += 1) {
      const value = values[index];
      if (typeof value !== "string") {
        wasTruncated = true;
        continue;
      }
      const boundedInput = boundProjectionInput(value);
      if (boundedInput.length !== value.length) wasTruncated = true;
      const safe = sanitize
        ? (safeOpaqueIdentifier(boundedInput) ? boundedInput : "[redacted]")
        : normalizeOutputText(boundedInput);
      const clipped = truncateUtf8(safe, MAX_FIELD_BYTES);
      if (clipped.truncated) wasTruncated = true;
      const itemBytes = Buffer.byteLength(clipped.value, "utf8");
      if (bytes + itemBytes > MAX_NESTED_BYTES) {
        wasTruncated = true;
        break;
      }
      bytes += itemBytes;
      output.push(clipped.value);
    }
  } catch {
    wasTruncated = true;
  }
  if (wasTruncated) truncation.fields.push(path);
  return output;
}

function safePlusMinus(value: number): number {
  return isSafeNonNegativeInteger(value) ? value : 0;
}

function projectTripleFile(
  file: TripleRecord["mechanism"]["files"][number],
  index: number,
  exposure: Exposure,
  truncation: Truncation,
): ProjectedTriple["files"][number] {
  const projected: ProjectedTriple["files"][number] = {
    path: projectText(file.path, exposure, `files[${index}].path`, truncation),
    plusMinus: [safePlusMinus(file.plusMinus[0]), safePlusMinus(file.plusMinus[1])],
    props: projectStringArray(file.props, exposure, `files[${index}].props`, truncation),
  };
  if (file.provenance !== undefined) projected.provenance = file.provenance;
  if (exposure === "raw" && file.excerpt !== undefined) {
    projected.excerpt = projectText(file.excerpt, exposure, `files[${index}].excerpt`, truncation);
  }
  return projected;
}

export interface ProjectedTeachCard {
  header: string;
  lines: readonly string[];
  evidence: string;
  expandable: boolean;
  match: "hash" | "similarity" | "ladder" | "card";
  recordId?: string;
  source?: string;
  provenance?: { commit: string; author: string; date: string; subject: string };
  truncatedFields: readonly string[];
}

/**
 * Project a teach card (header/lines/evidence from the renderers) plus the
 * match kind and, for a witness, the record id and source label. Under
 * sanitized exposure every string is redacted and the record id stays opaque;
 * the witness cwd is never projected. Assumed evidence (ladder) and change
 * cards carry no record id at all.
 */
export function projectExplain(
  card: { header: string; lines: readonly string[]; evidence: string; expandable: boolean },
  match: "hash" | "similarity" | "ladder" | "card",
  record: ExplainRecord | undefined,
  exposure: Exposure,
  provenance?: { commit: string; author: string; date: string; subject: string },
): ProjectedTeachCard {
  const truncation: Truncation = { fields: [] };
  const projected: ProjectedTeachCard = {
    header: projectText(card.header, exposure, "header", truncation),
    lines: projectStringArray(card.lines, exposure, "lines", truncation),
    evidence: projectText(card.evidence, exposure, "evidence", truncation),
    expandable: card.expandable,
    match,
    truncatedFields: truncation.fields,
  };
  if (record !== undefined) {
    projected.recordId = projectOpaqueId(record.id, "record.id", truncation, exposure === "sanitized");
    projected.source = projectText(record.source, exposure, "record.source", truncation);
  }
  if (provenance !== undefined) {
    projected.provenance = {
      commit: projectText(provenance.commit, exposure, "provenance.commit", truncation),
      author: projectText(provenance.author, exposure, "provenance.author", truncation),
      date: projectText(provenance.date, exposure, "provenance.date", truncation),
      subject: projectText(provenance.subject, exposure, "provenance.subject", truncation),
    };
  }
  return projected;
}

export function projectTriple(triple: TripleRecord, exposure: Exposure, sanitizeIds = false): ProjectedTriple {
  const bounded = boundTripleRecord(triple);
  const truncation: Truncation = { fields: [] };
  const projected: ProjectedTriple = {
    id: projectOpaqueId(bounded.id, "id", truncation, sanitizeIds),
    timestamp: bounded.ts,
    agent: bounded.agent,
    source: bounded.origin,
    files: bounded.mechanism.files.map((file, index) => projectTripleFile(file, index, exposure, truncation)),
    filesCovered: bounded.mechanism.files.map((file, index) => projectText(file.path, exposure, `filesCovered[${index}]`, truncation)),
    truncatedFiles: bounded.mechanism.truncatedFiles,
    complete: bounded.mechanism.coverageStatus === "complete"
      && bounded.mechanism.truncatedFiles === 0
      && bounded.mechanism.baseline === "captured"
      && bounded.mechanism.files.length > 0
      && bounded.mechanism.files.every((file) => file.provenance === "tool-observed" || file.provenance === "git-diff-inferred"),
    truncatedFields: truncation.fields,
  };
  if (bounded.mechanism.baseline !== undefined) projected.baseline = bounded.mechanism.baseline;
  if (bounded.mechanism.coverageStatus !== undefined) projected.coverageStatus = bounded.mechanism.coverageStatus;
  if (bounded.intent !== undefined) {
    projected.intent = projectText(bounded.intent.text, exposure, "intent", truncation);
  }
  if (bounded.rationale !== undefined) {
    projected.rationale = {
      text: projectText(bounded.rationale.text, exposure, "rationale.text", truncation),
      tags: projectStringArray(bounded.rationale.tags, exposure, "rationale.tags", truncation),
    };
  }
  if (bounded.mechanism.head !== undefined) {
    projected.head = projectText(bounded.mechanism.head, exposure, "mechanism.head", truncation);
  }
  if (exposure === "raw") projected.cwd = projectText(bounded.cwd, exposure, "cwd", truncation);
  return projected;
}

export function projectDiffText(
  value: string,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string {
  const boundedInput = boundProjectionInput(value);
  if (boundedInput.length !== value.length) truncation.fields.push(path);
  const redacted = redactSecretsAtBoundary(boundedInput);
  const normalized = exposure === "sanitized"
    ? redacted.split("\n").map((line) => redactText(line)).join("\n")
    : replaceAnsiAndControls(stripInvisibleControls(redacted), "", " ");
  const clipped = truncateUtf8(normalized, MAX_FIELD_BYTES);
  if (clipped.truncated) truncation.fields.push(path);
  return clipped.value;
}

export function projectWhyTriple(
  triple: TripleRecord,
  exposure: Exposure,
  diffSnippet?: string,
  commitSha?: string,
): ProjectedTriple {
  const projected = projectTriple(triple, exposure, exposure === "sanitized");
  if (diffSnippet !== undefined) {
    const truncation: Truncation = { fields: [] };
    projected.diff = projectDiffText(diffSnippet, exposure, "diff", truncation);
    if (commitSha !== undefined && commitSha !== "uncommitted") {
      projected.head = projectText(commitSha, exposure, "head", truncation);
    }
    if (truncation.fields.length > 0) {
      projected.truncatedFields = [...new Set([...projected.truncatedFields, ...truncation.fields])];
    }
  }
  return projected;
}

/** Normalize custom why-file evidence before it reaches the MCP response cap. */
export function projectWhyPossible(
  values: readonly WhyFilePossible[],
  limit: number,
  exposure: Exposure = "sanitized",
): ProjectedWhyPossible[] {
  const output: ProjectedWhyPossible[] = [];
  const maximum = Math.min(10, Math.max(0, Number.isSafeInteger(limit) ? limit : 0));
  let inputLength = 0;
  try {
    if (!Array.isArray(values)) return output;
    inputLength = Math.min(values.length, MAX_NESTED_ITEMS);
  } catch {
    return output;
  }
  for (let index = 0; index < inputLength && output.length < maximum; index += 1) {
    try {
      const value = values[index] as unknown as Record<string, unknown>;
      const ts = value.ts;
      if (typeof value !== "object" || value === null || Array.isArray(value) ||
          typeof value.id !== "string" || typeof ts !== "number" || !Number.isSafeInteger(ts) || ts < 0 ||
          value.source !== "agent-hook" || value.reason !== "path_may_be_omitted") continue;
      if (/[\u0000-\u001f\u007f-\u009f]/u.test(value.id)) continue;
      const truncation: Truncation = { fields: [] };
      output.push({
        id: projectOpaqueId(value.id, "possible.id", truncation, exposure === "sanitized"),
        ts,
        source: "agent-hook",
        reason: "path_may_be_omitted",
      });
    } catch {
      // A hostile custom MemoryQueries implementation cannot break MCP.
    }
  }
  return output;
}

export type RationaleAttribution =
  | "Repo invariant (.rocky/invariants.md)"
  | "Superseded note (replaced by a newer rule)"
  | "Retired note (no longer active)"
  | "Promoted to repo invariant (.rocky/invariants.md)"
  | "Recorded by a person"
  | "Active repo convention (cited code and test present on disk)"
  | "Test-anchored note (cited file changed since recorded; check source)"
  | "Code-anchored repo convention (cited code present on disk; unreviewed)"
  | "Unreviewed note (check current source before relying on it)"
  | "Stale note (cited code no longer matches disk)";

function isAnchoredPropose(record: Pick<RationaleRecord, "source" | "citations">): boolean {
  return record.source === "propose" && Array.isArray(record.citations) && record.citations.length > 0;
}

function projectLifecycleState(
  lifecycle: LifecycleState,
  path: string,
  truncation: Truncation,
  sanitizeIds: boolean,
): ProjectedLifecycleState {
  return {
    retired: lifecycle.retired,
    accepted: lifecycle.accepted,
    promoted: lifecycle.promoted,
    ...(lifecycle.supersededBy === undefined
      ? {}
      : { supersededBy: projectOpaqueId(lifecycle.supersededBy, `${path}.supersededBy`, truncation, sanitizeIds) }),
  };
}

/**
 * A rule the owner stated about no file has no code to be anchored to. Calling
 * it `unanchored` read as doubt about the owner, so its anchor status is left out.
 */
function projectAnchorStatus(
  tier: RationaleTier | undefined,
  anchorStatus: AnchorStatus,
  files: readonly string[] | undefined,
): { anchorStatus?: AnchorStatus } {
  const names = files !== undefined && files.length > 0;
  return tier === "human" && anchorStatus === "unanchored" && !names ? {} : { anchorStatus };
}

/**
 * Who stands behind a reason, in neutral third person for an agent reader:
 * derived from read-time tier, lifecycle state, anchor verification status, and
 * citation presence, never from a stored field. Retired, superseded, and
 * promoted rules are qualified before active tiers; fresh code/test citations
 * are checked present on disk right now; stale, drifted, notify, and unanchored
 * entries stay explicitly qualified.
 */
function rationaleAttribution(
  tier: RationaleTier,
  anchorStatus?: AnchorStatus,
  anchoredPropose = false,
  lifecycle?: LifecycleState,
): RationaleAttribution {
  if (tier === "repo-invariant") return "Repo invariant (.rocky/invariants.md)";
  if (lifecycle?.retired) {
    return lifecycle.supersededBy !== undefined
      ? "Superseded note (replaced by a newer rule)"
      : "Retired note (no longer active)";
  }
  if (lifecycle?.promoted) return "Promoted to repo invariant (.rocky/invariants.md)";
  if (anchorStatus === "stale") return "Stale note (cited code no longer matches disk)";
  if (tier === "human") return "Recorded by a person";
  if (tier === "test-anchored") {
    return anchorStatus === "fresh"
      ? "Active repo convention (cited code and test present on disk)"
      : "Test-anchored note (cited file changed since recorded; check source)";
  }
  return anchoredPropose && anchorStatus === "fresh"
    ? "Code-anchored repo convention (cited code present on disk; unreviewed)"
    : "Unreviewed note (check current source before relying on it)";
}

const RATIONALE_TIERS: ReadonlySet<unknown> = new Set<RationaleTier>(["repo-invariant", "human", "test-anchored", "candidate"]);
const ANCHOR_STATUSES: ReadonlySet<unknown> = new Set<AnchorStatus>(["fresh", "drifted", "stale", "unanchored"]);

export interface ProjectedWhyRationale {
  source: "human" | "notify" | "propose";
  agent: string;
  ts: number;
  text: string;
  files: string[];
  attribution: RationaleAttribution;
  tier: RationaleTier;
  anchorStatus: AnchorStatus;
  exclusiveWarning?: true;
  /** Repo-invariant tier only: the invariant's declared `Id:`. */
  invariantId?: string;
}

export interface ProjectedRelatedRationale extends ProjectedWhyRationale {
  relation: FileRelation;
  viaFile: string;
}

export interface ProjectedRepoIndexEntry {
  id: string;
  tier: RationaleTier;
  /** Absent for an owner rule that names no file. */
  anchorStatus?: AnchorStatus;
  attribution: RationaleAttribution;
  files: string[];
  summary: string;
  exclusiveWarning?: true;
  invariantId?: string;
}

export function projectRelatedRationales(
  entries: readonly RelatedRationaleEntry[],
  exposure: Exposure,
): { relatedRationales: ProjectedRelatedRationale[]; truncated: boolean } {
  const truncation: Truncation = { fields: [] };
  const relatedRationales: ProjectedRelatedRationale[] = [];
  for (const { record, standing, relation, viaFile } of entries) {
    if (record.source !== "human" && record.source !== "notify" && record.source !== "propose") continue;
    const at = `relatedRationales[${relatedRationales.length}]`;
    const canonVia = canonicalPath(viaFile, { platform: "unknown" }) || viaFile;
    relatedRationales.push({
      source: record.source,
      agent: record.agent,
      ts: record.ts,
      text: projectText(record.excerpt, exposure, `${at}.text`, truncation),
      files: projectRelativePathArray(canonicalNamedFiles(record.files ?? []), exposure, `${at}.files`, truncation),
      attribution: rationaleAttribution(standing.tier, standing.status, isAnchoredPropose(record), standing.lifecycle),
      tier: standing.tier,
      anchorStatus: standing.status,
      relation,
      viaFile: projectRelativePath(canonVia, exposure, `${at}.viaFile`, truncation),
      ...(standing.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
      ...(standing.invariantId === undefined ? {} : { invariantId: projectOpaqueId(standing.invariantId, `${at}.invariantId`, truncation, exposure === "sanitized") }),
    });
  }
  return { relatedRationales, truncated: truncation.fields.length > 0 };
}

export function projectRepoIndex(
  entries: readonly RepoInvariantIndexEntry[],
  exposure: Exposure,
  idProjector?: KnowledgeIdProjector,
): { repoIndex: ProjectedRepoIndexEntry[]; truncated: boolean } {
  const truncation: Truncation = { fields: [] };
  const repoIndex: ProjectedRepoIndexEntry[] = [];
  for (const entry of entries) {
    const at = `repoIndex[${repoIndex.length}]`;
    // Virtual `.rocky/invariants.md` entries have no durable `fetch_record` row;
    // keep them out of the handle map while still sanitizing unsafe IDs.
    const projectedId = (entry.tier !== "repo-invariant" ? idProjector?.(entry.id) : undefined)
      ?? projectOpaqueId(entry.id, `${at}.id`, truncation, exposure === "sanitized");
    repoIndex.push({
      id: projectedId,
      tier: entry.tier,
      ...projectAnchorStatus(entry.tier, entry.anchorStatus, entry.files),
      attribution: rationaleAttribution(entry.tier, entry.anchorStatus, entry.anchoredPropose === true, entry.lifecycle),
      files: projectRelativePathArray(canonicalNamedFiles(entry.files), exposure, `${at}.files`, truncation),
      summary: projectText(entry.summary, exposure, `${at}.summary`, truncation),
      ...(entry.exclusiveWarning === true ? { exclusiveWarning: true as const } : {}),
      ...(entry.invariantId === undefined ? {} : { invariantId: projectOpaqueId(entry.invariantId, `${at}.invariantId`, truncation, exposure === "sanitized") }),
    });
  }
  return { repoIndex, truncated: truncation.fields.length > 0 };
}

/**
 * The files a reason names, spelled the way `projectKnowledgeHits` spells
 * `filesCovered`: canonical, and once each. `./src/a.ts` and `src/a.ts` are one
 * file, and left raw the first reads as an absolute path to the sanitizer and
 * comes back as `.[redacted]`. A stored reason carries no origin to fold case by,
 * so the platform stays "unknown", as it does there.
 */
function canonicalNamedFiles(values: readonly string[]): string[] {
  const unique = new Set<string>();
  for (const value of values) {
    const path = canonicalPath(value, { platform: "unknown" });
    if (path) unique.add(path);
  }
  return [...unique];
}

/**
 * Reasons a human (`why --add --files`) or the notify lane (`agent-event --files`)
 * stated for one file, projected the way `search_knowledge` projects rationale
 * records: the text through `projectText`, the named files canonicalized and
 * de-duplicated and then through `projectStringArray`. Sanitized exposure redacts
 * and raw exposure shows no more than that tool already does. `truncated` says a
 * field was clipped, so a cut-short reason never passes for a whole one.
 * Agent-log reasons never get this far: only a speaker who named files scopes a
 * reason to them. Standing (tier, anchor status, exclusive wording) is the one
 * `rationalesForFileWithStanding` derived; no cwd, anchor, or citation leaves here.
 */
export function projectWhyRationales(
  entries: readonly FileRationaleEntry[],
  exposure: Exposure,
): { rationales: ProjectedWhyRationale[]; truncated: boolean } {
  const truncation: Truncation = { fields: [] };
  const rationales: ProjectedWhyRationale[] = [];
  for (const { record, standing } of entries) {
    if (record.source !== "human" && record.source !== "notify" && record.source !== "propose") continue;
    const at = `rationales[${rationales.length}]`;
    rationales.push({
      source: record.source,
      agent: record.agent,
      ts: record.ts,
      text: projectText(record.excerpt, exposure, `${at}.text`, truncation),
      files: projectRelativePathArray(canonicalNamedFiles(record.files ?? []), exposure, `${at}.files`, truncation),
      attribution: rationaleAttribution(standing.tier, standing.status, isAnchoredPropose(record), standing.lifecycle),
      tier: standing.tier,
      anchorStatus: standing.status,
      ...(standing.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
      ...(standing.invariantId === undefined ? {} : { invariantId: projectOpaqueId(standing.invariantId, `${at}.invariantId`, truncation, exposure === "sanitized") }),
    });
  }
  return { rationales, truncated: truncation.fields.length > 0 };
}

const MAX_CARD_PROMPT_CHARS = 200;
const MAX_CARD_QUOTE_CHARS = 500;
const MAX_BLOCKS_PER_CARD = 10;
const MAX_CARDS_PER_FILE = 10;
const CARD_ID_HEX_32 = /^[0-9a-f]{32}$/;

export interface ProjectedWhyCardSymbol {
  kind: string;
  name: string;
  container: string | null;
}

export interface ProjectedWhyCardLabel {
  id: string;
  args: Record<string, unknown>;
}

export interface ProjectedWhyCardBlock {
  seq: number;
  path: string;
  symbol: ProjectedWhyCardSymbol | null;
  labels: ProjectedWhyCardLabel[];
  importance: string;
  via: "edit" | "bash" | "other";
  line: number | null;
  added: number | null;
  removed: number | null;
  quote: string | null;
  bash_cmd: string | null;
}

export type ProjectedPromptKind =
  | { kind: "plain" }
  | { kind: "task_notification" }
  | { kind: "cross_session" }
  | { kind: "slash_command"; name: string; args: string };

export interface ProjectedWhyCardSequence {
  pattern: "fix_after_fail";
  command: string;
  exit_code: number;
  edit_seqs: number[];
  error_names: string | null;
}

export interface ProjectedWhyCard {
  card_id: string;
  ended_ms: number | null;
  started_ms: number;
  repo: string;
  prompt: string;
  prompt_kind: ProjectedPromptKind;
  agent_type: string;
  blocks: ProjectedWhyCardBlock[];
  sequence: ProjectedWhyCardSequence | null;
  more_blocks?: number;
}

export interface ProjectedWhyCardsResult {
  cards: ProjectedWhyCard[];
  cardsCoverage: CardsReadCoverage;
  truncated: boolean;
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function sliceCodePoints(
  value: string,
  maxChars: number,
  path: string,
  truncation: Truncation,
): string {
  if (value.length <= maxChars) return value;
  const chars = Array.from(value);
  if (chars.length <= maxChars) return value;
  truncation.fields.push(path);
  return chars.slice(0, maxChars).join("");
}

function projectClippedCardText(
  value: string,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
  maxChars: number,
): string {
  return sliceCodePoints(projectText(value, exposure, path, truncation), maxChars, path, truncation);
}

function projectCardId(
  value: string,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string {
  return CARD_ID_HEX_32.test(value)
    ? value
    : projectText(value, exposure, path, truncation);
}

function lastPathSegment(rootPath: string): string {
  const normalized = rootPath.replace(/\\/g, "/").replace(/\/+$/u, "");
  if (normalized.length === 0) return "";
  const slash = normalized.lastIndexOf("/");
  return slash >= 0 ? normalized.slice(slash + 1) : normalized;
}

function validateCardCoverage(coverage: unknown): CardsReadCoverage {
  try {
    if (!isPlainRecord(coverage)) return { complete: false, skipped: 0 };
    const reason = coverage.reason === "file-size-cap" || coverage.reason === "line-cap" || coverage.reason === "read-race"
      ? coverage.reason
      : undefined;
    const complete = coverage.complete === true;
    const skipped = isSafeNonNegativeInteger(coverage.skipped) ? coverage.skipped : 0;
    return reason === undefined ? { complete, skipped } : { complete, reason, skipped };
  } catch {
    return { complete: false, skipped: 0 };
  }
}

const SAFE_SLASH_COMMAND = /^\/[A-Za-z0-9:_.-]{1,64}$/;

function isSafeSlashCommandName(name: string): boolean {
  return SAFE_SLASH_COMMAND.test(name);
}

function projectPromptKind(
  kind: PromptKind,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): ProjectedPromptKind {
  if (kind.kind === "slash_command") {
    return {
      kind: "slash_command",
      name: isSafeSlashCommandName(kind.name)
        ? kind.name
        : projectText(kind.name, exposure, `${path}.name`, truncation),
      args: projectText(kind.args, exposure, `${path}.args`, truncation),
    };
  }
  return { kind: kind.kind };
}

function projectCardPrompt(
  title: string,
  kind: PromptKind,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): string {
  if (kind.kind === "slash_command" && isSafeSlashCommandName(kind.name)) {
    const singleLineArgs = kind.args.replace(/[\r\n\u2028\u2029]+/g, " ").trim();
    const projectedArgs = singleLineArgs.length > 0
      ? projectText(singleLineArgs, exposure, path, truncation).trim()
      : "";
    const joined = projectedArgs.length > 0 ? `${kind.name} ${projectedArgs}` : kind.name;
    return sliceCodePoints(joined, MAX_CARD_PROMPT_CHARS, path, truncation);
  }
  return projectClippedCardText(title, exposure, path, truncation, MAX_CARD_PROMPT_CHARS);
}

interface CardLabelArgSpec {
  readonly strings?: readonly string[];
  readonly numbers?: readonly string[];
}

// Strict per-label allowlist aligned with crates/rocky-facts/src/model.rs;
// literal `before`, `after`, and `version` values are never projected.
const CARD_LABEL_ARG_ALLOWLIST: Readonly<Record<string, CardLabelArgSpec>> = {
  params_changed: { numbers: ["added", "removed", "changed"] },
  symbol_renamed: { strings: ["from"] },
  call_added: { strings: ["name"] },
  call_removed: { strings: ["name"] },
  await_changed: { numbers: ["added", "removed"] },
  value_changed: { strings: ["name"] },
  config_changed: { strings: ["key"] },
  dep_added: { strings: ["name"] },
  dep_removed: { strings: ["name"] },
  dep_version: { strings: ["name"] },
  import_added: { strings: ["module"] },
  import_removed: { strings: ["module"] },
  test_added: { strings: ["name"] },
  test_removed: { strings: ["name"] },
  test_skipped: { strings: ["name"] },
  test_only: { strings: ["name"] },
  file_renamed: { strings: ["from"] },
  rewrite: { numbers: ["pct"] },
  lines_changed: { numbers: ["added", "removed"] },
};

function hasOwn(record: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

function projectCardLabelArgs(
  labelId: string,
  rawArgs: Record<string, unknown>,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): Record<string, unknown> {
  const spec = hasOwn(CARD_LABEL_ARG_ALLOWLIST, labelId)
    ? CARD_LABEL_ARG_ALLOWLIST[labelId]
    : undefined;
  if (!spec) return {};
  const out: Record<string, unknown> = {};
  for (const key of spec.strings ?? []) {
    if (!hasOwn(rawArgs, key)) continue;
    const value = rawArgs[key];
    if (typeof value === "string") {
      out[key] = projectText(value, exposure, `${path}.${key}`, truncation);
    }
  }
  for (const key of spec.numbers ?? []) {
    if (!hasOwn(rawArgs, key)) continue;
    const value = rawArgs[key];
    if (isSafeNonNegativeInteger(value)) {
      out[key] = value;
    }
  }
  return out;
}

function projectCardLabels(
  rawLabels: unknown,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): ProjectedWhyCardLabel[] | undefined {
  if (!Array.isArray(rawLabels)) return undefined;
  const bound = Math.min(rawLabels.length, MAX_NESTED_ITEMS);
  if (rawLabels.length > bound) truncation.fields.push(path);
  const projected: ProjectedWhyCardLabel[] = [];
  for (let index = 0; index < bound; index += 1) {
    const entry = rawLabels[index];
    if (!isPlainRecord(entry) || typeof entry.id !== "string") return undefined;
    const labelPath = `${path}[${index}]`;
    let args: Record<string, unknown> = {};
    if (entry.args !== undefined && entry.args !== null) {
      if (!isPlainRecord(entry.args)) return undefined;
      args = projectCardLabelArgs(entry.id, entry.args, exposure, `${labelPath}.args`, truncation);
    }
    projected.push({
      id: projectText(entry.id, exposure, `${labelPath}.id`, truncation),
      args,
    });
  }
  return projected;
}

function projectCardSymbol(
  rawSymbol: unknown,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): ProjectedWhyCardSymbol | null | undefined {
  if (rawSymbol === undefined || rawSymbol === null) return null;
  if (!isPlainRecord(rawSymbol) || typeof rawSymbol.kind !== "string" || typeof rawSymbol.name !== "string") {
    return undefined;
  }
  if (rawSymbol.container !== undefined && rawSymbol.container !== null && typeof rawSymbol.container !== "string") {
    return undefined;
  }
  return {
    kind: projectText(rawSymbol.kind, exposure, `${path}.kind`, truncation),
    name: projectText(rawSymbol.name, exposure, `${path}.name`, truncation),
    container: rawSymbol.container === undefined || rawSymbol.container === null
      ? null
      : projectText(rawSymbol.container, exposure, `${path}.container`, truncation),
  };
}

function optionalSafeCardInt(value: unknown): number | null | undefined {
  if (value === undefined || value === null) return null;
  return isSafeNonNegativeInteger(value) ? value : undefined;
}

function projectCardBlock(
  rawBlock: unknown,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): ProjectedWhyCardBlock | undefined {
  if (!isPlainRecord(rawBlock)) return undefined;
  if (!isSafeNonNegativeInteger(rawBlock.seq)) return undefined;
  if (typeof rawBlock.path !== "string" || rawBlock.path.length === 0) return undefined;
  if (typeof rawBlock.importance !== "string") return undefined;
  if (rawBlock.via !== undefined && typeof rawBlock.via !== "string") return undefined;

  const line = optionalSafeCardInt(rawBlock.line);
  const added = optionalSafeCardInt(rawBlock.added);
  const removed = optionalSafeCardInt(rawBlock.removed);
  if (line === undefined || added === undefined || removed === undefined) return undefined;

  let rawQuoteText: string | null = null;
  if (rawBlock.quote !== undefined && rawBlock.quote !== null) {
    if (!isPlainRecord(rawBlock.quote) || typeof rawBlock.quote.text !== "string") return undefined;
    rawQuoteText = rawBlock.quote.text;
  }

  let rawBashCmd: string | null = null;
  if (rawBlock.bash !== undefined && rawBlock.bash !== null) {
    if (!isPlainRecord(rawBlock.bash) || typeof rawBlock.bash.cmd !== "string") return undefined;
    rawBashCmd = rawBlock.bash.cmd;
  }

  const symbol = projectCardSymbol(rawBlock.symbol, exposure, `${path}.symbol`, truncation);
  if (symbol === undefined) return undefined;

  const labels = projectCardLabels(rawBlock.labels, exposure, `${path}.labels`, truncation);
  if (labels === undefined) return undefined;

  const via: "edit" | "bash" | "other" =
    rawBlock.via === undefined || rawBlock.via === "edit"
      ? "edit"
      : rawBlock.via === "bash"
        ? "bash"
        : "other";
  return {
    seq: rawBlock.seq,
    path: projectText(rawBlock.path, exposure, `${path}.path`, truncation),
    symbol,
    labels,
    importance: projectText(rawBlock.importance, exposure, `${path}.importance`, truncation),
    via,
    line,
    added,
    removed,
    quote: rawQuoteText === null
      ? null
      : projectClippedCardText(rawQuoteText, exposure, `${path}.quote`, truncation, MAX_CARD_QUOTE_CHARS),
    bash_cmd: rawBashCmd === null
      ? null
      : projectText(rawBashCmd, exposure, `${path}.bash_cmd`, truncation),
  };
}

function projectCardSequence(
  rawSequence: unknown,
  matchedSeqs: ReadonlySet<number>,
  exposure: Exposure,
  path: string,
  truncation: Truncation,
): ProjectedWhyCardSequence | null {
  if (!isPlainRecord(rawSequence)) return null;
  if (rawSequence.pattern !== "fix_after_fail") return null;
  if (typeof rawSequence.command !== "string") return null;
  if (typeof rawSequence.exit_code !== "number" || !Number.isSafeInteger(rawSequence.exit_code)) return null;
  if (!Array.isArray(rawSequence.edit_seqs)) return null;
  if (
    rawSequence.error_names !== undefined
    && rawSequence.error_names !== null
    && typeof rawSequence.error_names !== "string"
  ) {
    return null;
  }

  const editSeqBound = Math.min(rawSequence.edit_seqs.length, MAX_NESTED_ITEMS);
  const editSeqs: number[] = [];
  for (let index = 0; index < editSeqBound; index += 1) {
    const seq = rawSequence.edit_seqs[index];
    if (!isSafeNonNegativeInteger(seq)) return null;
    editSeqs.push(seq);
  }
  if (!editSeqs.some((seq) => matchedSeqs.has(seq))) return null;
  if (rawSequence.edit_seqs.length > editSeqBound) {
    truncation.fields.push(`${path}.edit_seqs`);
  }

  return {
    pattern: "fix_after_fail",
    command: projectText(rawSequence.command, exposure, `${path}.command`, truncation),
    exit_code: rawSequence.exit_code,
    edit_seqs: editSeqs,
    error_names: rawSequence.error_names === undefined || rawSequence.error_names === null
      ? null
      : projectText(rawSequence.error_names, exposure, `${path}.error_names`, truncation),
  };
}

/**
 * Project Desk change cards returned for one file through MCP boundaries:
 * strings run through `projectText` (passing through only 32-lowercase-hex
 * `card_id` values unchanged), stored code shas/tool IDs/flow are never
 * included, prompts and quotes are bounded with truncation recorded, and
 * invalid or hostile values cannot throw out of the projection.
 */
export function projectWhyCards(
  result: CardsForFile,
  exposure: Exposure,
  limit: number,
): ProjectedWhyCardsResult {
  const truncation: Truncation = { fields: [] };
  const cards: ProjectedWhyCard[] = [];
  const cardsCoverage = validateCardCoverage(result.coverage);
  const maxCards = Math.min(MAX_CARDS_PER_FILE, Math.max(0, isSafeNonNegativeInteger(limit) ? limit : 0));

  const rawCards = result.cards;
  const matchedMap = result.matched instanceof Map ? result.matched : undefined;
  if (!Array.isArray(rawCards)) {
    return { cards, cardsCoverage, truncated: false };
  }

  const cardBound = Math.min(rawCards.length, MAX_NESTED_ITEMS);
  for (let cardIndex = 0; cardIndex < cardBound && cards.length < maxCards; cardIndex += 1) {
    try {
      const rawCard = rawCards[cardIndex];
      if (!isPlainRecord(rawCard)) continue;
      const rawCardId = rawCard.card_id;
      const rawStartedMs = rawCard.started_ms;
      const rawEndedMs = rawCard.ended_ms;
      const rawCardRoot = rawCard.root;
      const rawCardMainRoot = rawCard.main_root;
      const rawCardAgentType = rawCard.agent_type;
      const rawCardPrompt = rawCard.prompt;
      if (typeof rawCardId !== "string" || rawCardId.length === 0) continue;
      if (!isSafeNonNegativeInteger(rawStartedMs)) continue;
      if (rawEndedMs !== undefined && rawEndedMs !== null && !isSafeNonNegativeInteger(rawEndedMs)) continue;
      if (typeof rawCardRoot !== "string") continue;
      if (rawCardMainRoot !== undefined && rawCardMainRoot !== null && typeof rawCardMainRoot !== "string") continue;
      if (rawCardAgentType !== undefined && typeof rawCardAgentType !== "string") continue;
      if (typeof rawCardPrompt !== "string") continue;

      const at = `cards[${cards.length}]`;
      const rawRoot = typeof rawCardMainRoot === "string" && rawCardMainRoot.length > 0
        ? rawCardMainRoot
        : rawCardRoot;
      const rawAgentType = typeof rawCardAgentType === "string" ? rawCardAgentType : "";

      const promptInput = rawCardPrompt.length > MAX_NESTED_BYTES
        ? rawCardPrompt.slice(0, MAX_NESTED_BYTES)
        : rawCardPrompt;
      if (promptInput.length !== rawCardPrompt.length) truncation.fields.push(`${at}.prompt`);
      const promptKind = classifyPrompt(promptInput);
      const title = promptTitle(promptInput);

      const blocks: ProjectedWhyCardBlock[] = [];
      const matchedSeqs = new Set<number>();
      let moreBlocks = 0;
      const matchingBlocks = matchedMap?.get(rawCardId);
      if (Array.isArray(matchingBlocks)) {
        const blockScanBound = Math.min(matchingBlocks.length, MAX_NESTED_ITEMS);
        const discardTruncation: Truncation = { fields: [] };
        for (let blockIndex = 0; blockIndex < blockScanBound; blockIndex += 1) {
          if (blocks.length < MAX_BLOCKS_PER_CARD) {
            const projectedBlock = projectCardBlock(
              matchingBlocks[blockIndex],
              exposure,
              `${at}.blocks[${blocks.length}]`,
              truncation,
            );
            if (projectedBlock !== undefined) {
              blocks.push(projectedBlock);
              matchedSeqs.add(projectedBlock.seq);
            }
          } else {
            const extraBlock = projectCardBlock(
              matchingBlocks[blockIndex],
              exposure,
              `${at}.blocks[${MAX_BLOCKS_PER_CARD + moreBlocks}]`,
              discardTruncation,
            );
            if (extraBlock !== undefined) {
              moreBlocks += 1;
              matchedSeqs.add(extraBlock.seq);
            }
          }
        }
        if (moreBlocks > 0 || matchingBlocks.length > blockScanBound) {
          truncation.fields.push(`${at}.blocks`);
        }
      }

      cards.push({
        card_id: projectCardId(rawCardId, exposure, `${at}.card_id`, truncation),
        ended_ms: rawEndedMs === undefined || rawEndedMs === null ? null : rawEndedMs,
        started_ms: rawStartedMs,
        repo: projectText(lastPathSegment(rawRoot), exposure, `${at}.repo`, truncation),
        prompt: projectCardPrompt(title, promptKind, exposure, `${at}.prompt`, truncation),
        prompt_kind: projectPromptKind(promptKind, exposure, `${at}.prompt_kind`, truncation),
        agent_type: projectText(rawAgentType, exposure, `${at}.agent_type`, truncation),
        blocks,
        sequence: projectCardSequence(rawCard.sequence, matchedSeqs, exposure, `${at}.sequence`, truncation),
        ...(moreBlocks > 0 ? { more_blocks: moreBlocks } : {}),
      });
    } catch {
      // A hostile card object cannot break MCP projection.
    }
  }

  return { cards, cardsCoverage, truncated: truncation.fields.length > 0 };
}

function safeKnowledgeString(value: unknown, maximum = MAX_FIELD_BYTES): string | undefined {
  if (typeof value !== "string") return undefined;
  const boundedInput = value.length > maximum * 2 ? value.slice(0, maximum * 2) : value;
  return truncateUtf8(boundedInput, maximum).value;
}

function safeKnowledgeId(value: unknown): string | undefined {
  const id = safeKnowledgeString(value);
  return id !== undefined && id.trim().length > 0 && !/[\u0000-\u001f\u007f-\u009f]/u.test(id) ? id : undefined;
}

function normalizeKnowledgeHit(value: unknown, now = Date.now()): KnowledgeSearchHit | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const id = safeKnowledgeId(raw.id);
    const ts = typeof raw.ts === "number" && Number.isSafeInteger(raw.ts) && raw.ts >= 0 ? raw.ts : undefined;
    const kind = raw.kind === "failure" || raw.kind === "fix" || raw.kind === "triple" || raw.kind === "note" || raw.kind === "rationale" || raw.kind === "explain"
      ? raw.kind
      : undefined;
    const snippet = safeKnowledgeString(raw.snippet);
    if (id === undefined || ts === undefined || ts > now || kind === undefined || snippet === undefined) return undefined;

    const score = typeof raw.score === "number" && Number.isFinite(raw.score)
      ? Math.min(1, Math.max(0, raw.score))
      : 0;
    const agent = isTripleAgent(raw.agent) && (kind === "triple" || raw.agent !== "gemini-cli") ? raw.agent : undefined;
    const sourceValue = safeKnowledgeString(raw.source);
    const source = sourceValue !== undefined && (
      (kind === "failure" && (sourceValue === "run" || sourceValue === "hook" || sourceValue === "watch" || sourceValue === "agent"))
      || (kind === "fix" && sourceValue === "fix")
      || (kind === "triple" && sourceValue === "agent-hook")
      || (kind === "note" && sourceValue === "note")
      || (kind === "rationale" && (sourceValue === "log-thinking" || sourceValue === "log-response" || sourceValue === "notify" || sourceValue === "human" || sourceValue === "mcp" || sourceValue === "agent-hook" || sourceValue === "rationale" || RATIONALE_SOURCE_PATTERN.test(sourceValue)))
      || (kind === "explain" && (sourceValue === "agent-hook" || sourceValue === "explain" || typeof sourceValue === "string"))
    ) ? sourceValue : undefined;
    if ((raw.agent !== undefined && agent === undefined) || (raw.source !== undefined && source === undefined)) {
      return undefined;
    }
    const rawComplete = typeof raw.complete === "boolean" ? raw.complete : undefined;
    const coverageProof = hasCanonicalKnowledgeProof(value);
    const coverageStatus = raw.coverageStatus === "complete" || raw.coverageStatus === "truncated" || raw.coverageStatus === "unknown"
      ? raw.coverageStatus
      : raw.coverageStatus === undefined ? undefined : "unknown";
    const rawTruncatedFiles = raw.truncatedFiles;
    const truncatedValid = rawTruncatedFiles === undefined || isSafeNonNegativeInteger(rawTruncatedFiles);
    const truncatedFiles: number = truncatedValid && typeof rawTruncatedFiles === "number" ? rawTruncatedFiles : 0;
    const rawFilesCovered = raw.filesCovered;
    let filesCovered: string[] | undefined;
    let filesCoveredLength = 0;
    let filesCoveredTruncated = false;
    let filesCoveredOmitted = 0;
    let filesCoveredBytes = 0;
    let filesCoveredMalformed = false;
    if (rawFilesCovered !== undefined) {
      if (!Array.isArray(rawFilesCovered)) {
        filesCovered = [];
        filesCoveredMalformed = true;
      } else {
        let length = 0;
        try {
          length = rawFilesCovered.length;
          if (!Number.isSafeInteger(length) || length < 0) {
            filesCovered = [];
            filesCoveredMalformed = true;
            length = 0;
          }
        } catch {
          filesCovered = [];
          filesCoveredMalformed = true;
        }
        filesCoveredLength = length;
        // Snapshot only a small, byte-bounded witness prefix.  This is the
        // trust boundary: downstream normalization and projection must never
        // walk an attacker-controlled 20k-entry array a second time.
        const bound = Math.min(length, MAX_NESTED_ITEMS);
        const normalized: string[] = [];
        for (let index = 0; index < bound; index += 1) {
          if (filesCoveredBytes >= MAX_NESTED_BYTES) {
            filesCoveredTruncated = true;
            filesCoveredOmitted += length - index;
            break;
          }
          let file: unknown;
          try { file = rawFilesCovered[index]; } catch {
            filesCoveredMalformed = true;
            filesCoveredTruncated = true;
            filesCoveredOmitted += Math.max(1, length - index);
            break;
          }
          if (typeof file !== "string" || file.length > MAX_FIELD_BYTES * 2) {
            filesCoveredMalformed = true;
            continue;
          }
          let fileBytes: number;
          try { fileBytes = Buffer.byteLength(file, "utf8"); } catch {
            filesCoveredMalformed = true;
            continue;
          }
          if (fileBytes > MAX_FIELD_BYTES * 2) {
            filesCoveredMalformed = true;
            continue;
          }
          if (filesCoveredBytes + fileBytes > MAX_NESTED_BYTES) {
            filesCoveredTruncated = true;
            filesCoveredOmitted += length - index;
            break;
          }
          normalized.push(file);
          filesCoveredBytes += fileBytes;
        }
        if (length > bound && !filesCoveredTruncated) {
          filesCoveredTruncated = true;
          filesCoveredOmitted += length - bound;
        }
        filesCovered = normalized;
      }
    }
    if (!Number.isSafeInteger(truncatedFiles + filesCoveredOmitted)) filesCoveredMalformed = true;
    const malformedCoverage = filesCoveredMalformed
      || !truncatedValid
      || (raw.coverageStatus !== undefined && coverageStatus === "unknown" && raw.coverageStatus !== "unknown");
    const coverageOmission = filesCoveredTruncated || filesCoveredOmitted > 0;
    const reportedTruncatedFiles = truncatedValid && Number.isSafeInteger(truncatedFiles + filesCoveredOmitted)
      ? truncatedFiles + filesCoveredOmitted
      : 0;
    let normalizedStatus: KnowledgeSearchHit["coverageStatus"] = coverageStatus;
    let normalizedComplete = rawComplete;
    if (kind !== "triple" && (rawFilesCovered !== undefined || rawTruncatedFiles !== undefined
      || raw.coverageStatus !== undefined || rawComplete !== undefined)) {
      normalizedStatus = "unknown";
      normalizedComplete = false;
    }
    if (malformedCoverage || coverageOmission || (truncatedFiles > 0 && normalizedStatus === "complete")) {
      normalizedStatus = malformedCoverage ? "unknown" : "truncated";
      normalizedComplete = false;
    }
    if (normalizedComplete === true && (kind !== "triple" || normalizedStatus !== "complete" || filesCovered === undefined)) {
      normalizedComplete = false;
    }
    // KnowledgeSearchHit intentionally carries only bounded file names, not
    // baseline/provenance proof.  The canonical in-process query marks its
    // complete result explicitly; custom providers cannot upgrade a hit by
    // merely setting `complete` or `coverageStatus` to a strong value.
    const provenComplete = kind === "triple"
      && coverageProof
      && normalizedComplete === true
      && normalizedStatus === "complete"
      && filesCovered !== undefined;
    if (kind === "triple" && normalizedStatus === "complete" && !provenComplete) {
      normalizedComplete = false;
      normalizedStatus = filesCoveredTruncated || filesCoveredLength > MAX_TRIPLE_FILES
        ? "truncated"
        : "unknown";
    }
    // Read-time standing is meaningful only on rationale hits; an unknown value is dropped, not guessed.
    const rawTier = kind === "rationale" ? raw.tier : undefined;
    const rawAnchorStatus = kind === "rationale" ? raw.anchorStatus : undefined;
    const tier = RATIONALE_TIERS.has(rawTier) ? rawTier as RationaleTier : undefined;
    const anchorStatus = ANCHOR_STATUSES.has(rawAnchorStatus) ? rawAnchorStatus as AnchorStatus : undefined;
    const exclusiveWarning = kind === "rationale" && raw.exclusiveWarning === true;
    const anchoredPropose = kind === "rationale" && raw.anchoredPropose === true;
    let lifecycle: LifecycleState | undefined;
    if (kind === "rationale" && typeof raw.lifecycle === "object" && raw.lifecycle !== null && !Array.isArray(raw.lifecycle)) {
      const rawLife = raw.lifecycle as Record<string, unknown>;
      const retired = rawLife.retired === true;
      const accepted = rawLife.accepted === true;
      const promoted = rawLife.promoted === true;
      const supersededBy = safeKnowledgeId(rawLife.supersededBy);
      if (retired || accepted || promoted || supersededBy !== undefined) {
        lifecycle = {
          retired,
          accepted,
          promoted,
          ...(supersededBy === undefined ? {} : { supersededBy }),
        };
      }
    }
    // Bounded before any scan. One char past twice the field cap lets projectText's input bound see and record the
    // clip even when sanitizing later collapses the text; a blank kept prefix carries no id and is dropped.
    const boundedInvariantId = tier === "repo-invariant" && typeof raw.invariantId === "string"
      ? raw.invariantId.slice(0, MAX_FIELD_BYTES * 2 + 1)
      : undefined;
    const invariantId = boundedInvariantId !== undefined && boundedInvariantId.slice(0, MAX_FIELD_BYTES * 2).trim().length > 0
      ? boundedInvariantId
      : undefined;
    let evidence: RationaleEvidence | undefined;
    if (kind === "rationale" && raw.evidence !== undefined && typeof raw.evidence === "object" && raw.evidence !== null) {
      const ev = raw.evidence as Record<string, unknown>;
      if (ev.status === "invalidated" || ev.status === "relocated" || ev.status === "renamed" || ev.status === "uncertain") {
        const path = typeof ev.path === "string" && ev.path.length > 0 ? ev.path : undefined;
        const unknown = typeof ev.unknown === "string" && ev.unknown.length > 0 ? ev.unknown : undefined;
        evidence = {
          status: ev.status,
          ...(path === undefined ? {} : { path }),
          ...(unknown === undefined ? {} : { unknown }),
        };
      }
    }
    return {
      id,
      ts,
      kind,
      snippet,
      score,
      ...(agent === undefined ? {} : { agent }),
      ...(source === undefined ? {} : { source }),
      ...(tier === undefined ? {} : { tier }),
      ...(anchorStatus === undefined ? {} : { anchorStatus }),
      ...(evidence === undefined ? {} : { evidence }),
      ...(lifecycle === undefined ? {} : { lifecycle }),
      ...(exclusiveWarning ? { exclusiveWarning } : {}),
      ...(anchoredPropose ? { anchoredPropose: true } : {}),
      ...(invariantId === undefined ? {} : { invariantId }),
      ...(filesCovered === undefined ? {} : { filesCovered }),
      ...(rawTruncatedFiles === undefined && filesCoveredOmitted === 0 || !truncatedValid ? {} : { truncatedFiles: reportedTruncatedFiles }),
      ...(normalizedComplete === undefined ? {} : { complete: normalizedComplete }),
      ...(normalizedStatus === undefined ? {} : { coverageStatus: normalizedStatus }),
    };
  } catch {
    return undefined;
  }
}

export function projectKnowledgeHits(
  hits: readonly KnowledgeSearchHit[],
  exposure: Exposure,
  idProjector?: KnowledgeIdProjector,
): ProjectedKnowledgeResponse {
  const project = (hit: KnowledgeSearchHit, preserveCanonicalMultiplicity = false): ProjectedKnowledgeHit => {
    const truncation: Truncation = { fields: [] };
    let filesCovered: string[] | undefined;
    let truncatedFiles: number | undefined;
    let coverageStatus: ProjectedKnowledgeHit["coverageStatus"] = hit.coverageStatus;
    let complete = hit.complete;
    if (hit.filesCovered !== undefined || hit.kind === "triple") {
      const sourceFiles = Array.isArray(hit.filesCovered) ? hit.filesCovered : [];
      const inputBounded = sourceFiles.length > MAX_KNOWLEDGE_FILE_INPUTS
        ? sourceFiles.slice(0, MAX_KNOWLEDGE_FILE_INPUTS)
        : sourceFiles;
      const unique = new Map<string, string>();
      let invalid = !Array.isArray(hit.filesCovered) && hit.filesCovered !== undefined;
      let hasAbsolute = false;
      let hasRelative = false;
      if (hit.kind === "triple" && sourceFiles.length === 0) invalid = true;
      if (sourceFiles.length > MAX_KNOWLEDGE_FILE_INPUTS) invalid = true;
      for (const value of inputBounded) {
        if (typeof value !== "string") {
          invalid = true;
          continue;
        }
        // A projected hit has no durable origin/cwd metadata. Preserve case
        // instead of consulting reader process.platform, which could collapse
        // distinct POSIX paths after cross-platform reload.
        const path = canonicalPath(value, { platform: "unknown" });
        if (!path) {
          invalid = true;
          continue;
        }
        if (/^(?:\/|[A-Za-z]:\/)/u.test(path)) hasAbsolute = true;
        else hasRelative = true;
        if (preserveCanonicalMultiplicity) unique.set(`${path}\u0000${unique.size}`, path);
        else if (!unique.has(path)) unique.set(path, path);
      }
      // Hits do not carry cwd/origin metadata. Mixed absolute and relative
      // spellings cannot be proven to identify one file, so never claim
      // complete coverage for that ambiguous projection.
      if (hasAbsolute && hasRelative) invalid = true;
      const allCount = unique.size;
      const bounded = [...unique.values()].slice(0, MAX_TRIPLE_FILES);
      const omitted = Math.max(0, allCount - bounded.length);
      const declaredValid = hit.truncatedFiles === undefined || isSafeNonNegativeInteger(hit.truncatedFiles);
      if (!declaredValid) invalid = true;
      const declared = declaredValid && hit.truncatedFiles !== undefined ? hit.truncatedFiles : 0;
      const total = declared + omitted;
      if (!Number.isSafeInteger(total)) invalid = true;
      truncatedFiles = Number.isSafeInteger(total) ? total : 0;
      if (omitted > 0 && coverageStatus === "complete") coverageStatus = "truncated";
      if (coverageStatus !== "complete" && coverageStatus !== "truncated") coverageStatus = "unknown";
      if (invalid) coverageStatus = "unknown";
      complete = coverageStatus === "complete" && truncatedFiles === 0 && complete === true;
      filesCovered = projectRelativePathArray(bounded, exposure, "filesCovered", truncation);
      if (omitted > 0 || sourceFiles.length > inputBounded.length || (hit.filesCovered?.length ?? 0) > bounded.length) {
        truncation.fields.push("filesCovered");
      }
    }
    if (truncatedFiles !== undefined && truncatedFiles > 0 && coverageStatus === "complete") {
      coverageStatus = "truncated";
      complete = false;
    }
    const projected: ProjectedKnowledgeHit = {
      id: idProjector?.(hit.id)
        ?? projectOpaqueId(hit.id, "id", truncation, exposure === "sanitized"),
      ts: hit.ts,
      kind: hit.kind,
      snippet: projectText(hit.snippet, exposure, "snippet", truncation),
      score: Number.isFinite(hit.score) ? hit.score : 0,
      ...(hit.agent === undefined ? {} : { agent: hit.agent }),
      ...(hit.source === undefined ? {} : { source: projectText(hit.source, exposure, "source", truncation) }),
      ...(filesCovered === undefined ? {} : { filesCovered }),
      ...(truncatedFiles === undefined ? {} : { truncatedFiles }),
      ...(complete === undefined ? {} : { complete }),
      ...(coverageStatus === undefined ? {} : { coverageStatus }),
      ...(hit.tier === undefined ? {} : { tier: hit.tier, attribution: rationaleAttribution(hit.tier, hit.anchorStatus, hit.anchoredPropose === true, hit.lifecycle) }),
      ...(hit.anchorStatus === undefined ? {} : projectAnchorStatus(hit.tier, hit.anchorStatus, filesCovered)),
      ...(hit.evidence === undefined ? {} : {
        evidence: {
          status: hit.evidence.status,
          ...(hit.evidence.path === undefined ? {} : { path: projectRelativePath(hit.evidence.path, exposure, "evidence.path", truncation) }),
          ...(hit.evidence.unknown === undefined ? {} : { unknown: projectText(hit.evidence.unknown, exposure, "evidence.unknown", truncation) }),
        },
      }),
      ...(hit.lifecycle !== undefined && (hit.lifecycle.retired || hit.lifecycle.promoted || hit.lifecycle.supersededBy !== undefined)
        ? { lifecycle: projectLifecycleState(hit.lifecycle, "lifecycle", truncation, exposure === "sanitized") }
        : {}),
      ...(hit.exclusiveWarning === true ? { exclusiveWarning: true as const } : {}),
      ...(hit.invariantId === undefined ? {} : { invariantId: projectOpaqueId(hit.invariantId, "invariantId", truncation, exposure === "sanitized") }),
      truncatedFields: truncation.fields,
    };
    return projected;
  };
  const items: ProjectedKnowledgeHit[] = [];
  let serializedItemBytes = 0;
  const responsePrefix = Buffer.byteLength(JSON.stringify({ exposure, items: [] }).replace("[]}", "["), "utf8");
  const responseBytes = (truncatedValue: boolean, additional = 0, includeComma = false): number => {
    const suffix = `],"truncated":${truncatedValue ? "true" : "false"}}`;
    return responsePrefix + serializedItemBytes + additional + (includeComma ? 1 : 0) + Buffer.byteLength(suffix, "utf8");
  };
  let inputTruncated = false;
  let inputLength = 0;
  try {
    if (Array.isArray(hits)) {
      const length = hits.length;
      if (!Number.isSafeInteger(length) || length < 0) return { exposure, items, truncated: true };
      inputTruncated = length > MAX_KNOWLEDGE_HIT_INPUTS;
      inputLength = Math.min(length, MAX_KNOWLEDGE_HIT_INPUTS);
    } else {
      return { exposure, items, truncated: true };
    }
  } catch {
    return { exposure, items, truncated: true };
  }
  let truncated = inputTruncated;
  let workBytes = 0;
  for (let index = 0; index < inputLength; index += 1) {
    if (workBytes > PROJECTION_WORK_BUDGET_BYTES - PROJECTION_WORK_ITEM_BYTES) {
      truncated = true;
      break;
    }
    let candidate: unknown;
    try {
      candidate = hits[index];
    } catch {
      truncated = true;
      break;
    }
    const hit = normalizeKnowledgeHit(candidate);
    if (hit === undefined) {
      workBytes += PROJECTION_WORK_ITEM_BYTES;
      truncated = true;
      continue;
    }
    workBytes += projectionWorkBytes(hit);
    const item = project(hit, hasCanonicalKnowledgeProof(candidate));
    let serialized: string;
    try {
      serialized = JSON.stringify(item);
    } catch {
      truncated = true;
      continue;
    }
    const itemBytes = Buffer.byteLength(serialized, "utf8");
    if (responseBytes(truncated, itemBytes, items.length > 0) > MAX_RESPONSE_BYTES) {
      truncated = true;
      continue;
    }
    items.push(item);
    serializedItemBytes += itemBytes + (items.length > 1 ? 1 : 0);
  }
  return { exposure, items, truncated };
}

function projectFailureRecord(failure: FailureRecord, exposure: Exposure, sanitizeIds = false): Record<string, unknown> {
  const truncation: Truncation = { fields: [] };
  const projected: Record<string, unknown> = {
    kind: "failure",
    id: projectOpaqueId(failure.id, "record.id", truncation, sanitizeIds),
    ts: failure.ts,
    cmd: projectText(failure.cmd, exposure, "record.cmd", truncation),
    exitCode: failure.exitCode,
    fingerprint: projectText(failure.fingerprint, exposure, "record.fingerprint", truncation),
    signature: projectSignature(failure.signature, exposure, "record.signature", truncation),
    truncatedFields: truncation.fields,
  };
  if (failure.origin !== undefined) projected.origin = failure.origin;
  if (failure.resolvedBy !== undefined) projected.resolvedBy = projectOpaqueId(failure.resolvedBy, "record.resolvedBy", truncation, sanitizeIds);
  if (exposure === "raw") {
    projected.cwd = projectText(failure.cwd, exposure, "record.cwd", truncation);
    projected.excerpt = projectText(failure.excerpt, exposure, "record.excerpt", truncation);
  }
  return projected;
}

function projectFixRecord(fix: FixRecord, exposure: Exposure, sanitizeIds = false): Record<string, unknown> {
  const truncation: Truncation = { fields: [] };
  const projected: Record<string, unknown> = {
    kind: "fix",
    id: projectOpaqueId(fix.id, "record.id", truncation, sanitizeIds),
    ts: fix.ts,
    cmd: projectText(fix.cmd, exposure, "record.cmd", truncation),
    failureIds: projectOpaqueIds(fix.failureIds, "record.failureIds", truncation, sanitizeIds),
    truncatedFields: truncation.fields,
  };
  if (fix.links !== undefined) {
    const links: FixRecord["links"] = [];
    try {
      const length = Number.isSafeInteger(fix.links.length) && fix.links.length >= 0 ? fix.links.length : 0;
      const bound = Math.min(length, MAX_NESTED_ITEMS);
      if (length > bound) truncation.fields.push("record.links");
      for (let index = 0; index < bound; index += 1) {
        const link = fix.links[index];
        // A bounded-but-unrecognized basis (e.g. sequence, or a future
        // value) is weak evidence to project, not a reason to filter the
        // link out of the response. Only a genuinely malformed basis keeps
        // flagging truncatedFields the way it did before.
        if (!link || typeof link.id !== "string" || !isBoundedLinkBasis(link.basis)
            || (link.confidence !== undefined && link.confidence !== "confirmed" && link.confidence !== "possible")) {
          truncation.fields.push("record.links");
          continue;
        }
        // An unrecognized or non-confirmable basis can never present as
        // confirmed. Leave an absent confidence undefined; never invent one.
        const normalizedConfidence: LinkConfidence | undefined = link.confidence === undefined
          ? undefined
          : (!isConfirmableLinkBasis(link.basis) && link.confidence === "confirmed" ? "possible" : link.confidence);
        links.push({ id: link.id, basis: link.basis, ...(normalizedConfidence === undefined ? {} : { confidence: normalizedConfidence }) });
      }
    } catch {
      truncation.fields.push("record.links");
    }
    projected.links = links.map((link, index) => ({
      id: projectOpaqueId(link.id, `record.links[${index}].id`, truncation, sanitizeIds),
      basis: link.basis,
      ...(link.confidence === undefined ? {} : { confidence: link.confidence }),
    }));
  }
  if (fix.candidateFailureIds !== undefined) {
    projected.candidateFailureIds = projectOpaqueIds(fix.candidateFailureIds, "record.candidateFailureIds", truncation, sanitizeIds);
  }
  if (exposure === "raw") projected.cwd = projectText(fix.cwd, exposure, "record.cwd", truncation);
  return projected;
}

function projectRationaleRecord(
  rationale: RationaleRecord,
  exposure: Exposure,
  sanitizeIds = false,
  standing?: RationaleStanding,
): Record<string, unknown> {
  const truncation: Truncation = { fields: [] };
  const projected: Record<string, unknown> = {
    kind: "rationale",
    id: projectOpaqueId(rationale.id, "record.id", truncation, sanitizeIds),
    ts: rationale.ts,
    source: rationale.source,
    agent: rationale.agent,
    text: projectText(rationale.excerpt, exposure, "record.text", truncation),
    files: projectRelativePathArray(canonicalNamedFiles(rationale.files ?? []), exposure, "record.files", truncation),
    ...(standing === undefined
      ? {}
      : {
          tier: standing.tier,
          ...projectAnchorStatus(standing.tier, standing.status, rationale.files),
          hidden: standing.hidden,
          lifecycle: projectLifecycleState(standing.lifecycle, "record.lifecycle", truncation, sanitizeIds),
          attribution: rationaleAttribution(standing.tier, standing.status, isAnchoredPropose(rationale), standing.lifecycle),
          ...(standing.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
        }),
    truncatedFields: truncation.fields,
  };
  if (Array.isArray(rationale.citations) && rationale.citations.length > 0) {
    const bound = Math.min(rationale.citations.length, MAX_NESTED_ITEMS);
    if (rationale.citations.length > bound) truncation.fields.push("record.citations");
    projected.citations = rationale.citations.slice(0, bound).map((c, idx) => ({
      path: projectText(canonicalPath(c.path, { platform: "unknown" }) || c.path, exposure, `record.citations[${idx}].path`, truncation),
      lineStart: c.lineStart,
      lineEnd: c.lineEnd,
    }));
  }
  if (Array.isArray(rationale.claimSymbols) && rationale.claimSymbols.length > 0) {
    projected.claimSymbols = projectStringArray(rationale.claimSymbols, exposure, "record.claimSymbols", truncation);
  }
  if (exposure === "raw") projected.cwd = projectText(rationale.cwd, exposure, "record.cwd", truncation);
  return projected;
}

function projectExplainRecord(
  explain: ExplainRecord,
  exposure: Exposure,
  sanitizeIds = false,
): Record<string, unknown> {
  const truncation: Truncation = { fields: [] };
  const canonPath = canonicalPath(explain.path, { platform: "unknown" }) || explain.path;
  const projected: Record<string, unknown> = {
    kind: "explain",
    id: projectOpaqueId(explain.id, "record.id", truncation, sanitizeIds),
    ts: explain.ts,
    path: projectText(canonPath, exposure, "record.path", truncation),
    source: projectText(explain.source, exposure, "record.source", truncation),
    code: projectText(explain.code, exposure, "record.code", truncation),
    business: projectText(explain.business, exposure, "record.business", truncation),
    truncatedFields: truncation.fields,
  };
  if (explain.snippet !== undefined) {
    projected.snippet = projectText(explain.snippet, exposure, "record.snippet", truncation);
  }
  if (explain.contentHash !== undefined) {
    projected.contentHash = projectText(explain.contentHash, exposure, "record.contentHash", truncation);
  }
  if (explain.git !== undefined) {
    const git: Record<string, unknown> = {};
    if (explain.git.base !== undefined) {
      git.base = projectText(explain.git.base, exposure, "record.git.base", truncation);
    }
    if (explain.git.dirty !== undefined) {
      git.dirty = explain.git.dirty;
    }
    if (explain.git.snapshot !== undefined) {
      git.snapshot = projectText(explain.git.snapshot, exposure, "record.git.snapshot", truncation);
    }
    if (Object.keys(git).length > 0) projected.git = git;
  }
  if (exposure === "raw") {
    projected.cwd = projectText(explain.cwd, exposure, "record.cwd", truncation);
  }
  return projected;
}

export function projectMemoryRecord(
  record: MemoryRecord,
  exposure: Exposure,
  sanitizeIds = false,
  rationaleStanding?: RationaleStanding,
): Record<string, unknown> | undefined {
  if (record.kind === "failure") return projectFailureRecord(record, exposure, sanitizeIds);
  if (record.kind === "fix") return projectFixRecord(record, exposure, sanitizeIds);
  if (record.kind === "triple") return projectTriple(record, exposure, sanitizeIds) as unknown as Record<string, unknown>;
  if (record.kind === "rationale") return projectRationaleRecord(record, exposure, sanitizeIds, rationaleStanding);
  if (record.kind === "explain") return projectExplainRecord(record, exposure, sanitizeIds);
  return undefined;
}

function cloneFailure(failure: FailureRecord, exposure: Exposure, truncation: Truncation): FailureRecord {
  const allowed = {
    kind: "failure" as const,
    id: failure.id,
    ts: failure.ts,
    cwd: failure.cwd,
    cmd: failure.cmd,
    exitCode: failure.exitCode,
    fingerprint: failure.fingerprint,
    signature: failure.signature,
    excerpt: failure.excerpt,
    origin: failure.origin,
  };
  const clone: FailureRecord = {
    kind: "failure",
    id: projectOpaqueId(allowed.id, "rawRecord.failure.id", truncation),
    ts: allowed.ts,
    cwd: projectText(allowed.cwd, exposure, "rawRecord.failure.cwd", truncation),
    cmd: projectText(allowed.cmd, exposure, "rawRecord.failure.cmd", truncation),
    exitCode: allowed.exitCode,
    fingerprint: projectText(allowed.fingerprint, exposure, "rawRecord.failure.fingerprint", truncation),
    signature: projectSignature(allowed.signature, exposure, "rawRecord.failure.signature", truncation),
    excerpt: projectText(allowed.excerpt, exposure, "rawRecord.failure.excerpt", truncation),
  };
  if (allowed.origin !== undefined) clone.origin = allowed.origin;
  return clone;
}

// Exported so the bounded-basis/confidence-normalization invariant can be
// pinned by a direct unit test: the
// function's sole production caller (projectHit, via the untrusted-provider
// snapshot in snapshotSourceFix) strips `links` before this ever sees one
// today, so a test that only went through the public projectRecallHits
// surface could never actually exercise this branch.
export function cloneFix(fix: FixRecord, exposure: Exposure, truncation: Truncation): FixRecord {
  const allowed = {
    kind: "fix" as const,
    id: fix.id,
    ts: fix.ts,
    cwd: fix.cwd,
    cmd: fix.cmd,
    failureIds: fix.failureIds,
    candidateFailureIds: fix.candidateFailureIds,
    links: fix.links,
  };
  const projected: FixRecord = {
    kind: "fix",
    id: projectOpaqueId(allowed.id, "rawRecord.fix.id", truncation),
    ts: allowed.ts,
    cwd: projectText(allowed.cwd, exposure, "rawRecord.fix.cwd", truncation),
    cmd: projectText(allowed.cmd, exposure, "rawRecord.fix.cmd", truncation),
    failureIds: projectOpaqueIds(allowed.failureIds, "rawRecord.fix.failureIds", truncation),
  };
  if (allowed.links !== undefined) {
    // Same bounded-basis rule the other three FixLink readers enforce
    // (parseFixLinks, safeProviderFixRecord/mcp/tools.ts, projectFixRecord
    // above): the invariant must live in the code, not in caller discipline,
    // so the next data source wired into projectHit inherits it for free
    //. `fix` here is already a
    // parseFixLinks-validated FixRecord from durable memory, so this is
    // belt-and-suspenders today, but it closes the gap for tomorrow.
    const links: NonNullable<FixRecord["links"]> = [];
    for (const link of allowed.links) {
      if (!link || typeof link.id !== "string" || !isBoundedLinkBasis(link.basis)
          || (link.confidence !== undefined && link.confidence !== "confirmed" && link.confidence !== "possible")) {
        truncation.fields.push("rawRecord.fix.links");
        continue;
      }
      // An unrecognized or non-confirmable basis can never present as
      // confirmed. Leave an absent confidence undefined; never invent one.
      const normalizedConfidence: LinkConfidence | undefined = link.confidence === undefined
        ? undefined
        : (!isConfirmableLinkBasis(link.basis) && link.confidence === "confirmed" ? "possible" : link.confidence);
      links.push({
        id: projectOpaqueId(link.id, `rawRecord.fix.links[${links.length}].id`, truncation),
        basis: link.basis,
        ...(normalizedConfidence === undefined ? {} : { confidence: normalizedConfidence }),
      });
    }
    projected.links = links;
  }
  if (allowed.candidateFailureIds !== undefined) {
    projected.candidateFailureIds = projectOpaqueIds(
      allowed.candidateFailureIds,
      "rawRecord.fix.candidateFailureIds",
      truncation,
    );
  }
  return projected;
}

function projectHit(hit: SourceHit, exposure: Exposure, candidateId: string): ProjectedRecallHit {
  const truncation: Truncation = { fields: [] };
  const failure = hit.failure;
  const allowed = {
    candidateId,
    fingerprint: failure.fingerprint,
    timestamp: failure.ts,
    exitCode: failure.exitCode,
    origin: failure.origin ?? "run",
    signature: failure.signature,
    hasFix: hit.fix !== undefined,
    command: failure.cmd,
    ...(hit.fix === undefined ? {} : { fixCommand: hit.fix.cmd }),
    cwd: failure.cwd,
    excerpt: failure.excerpt,
  };
  const projected: ProjectedRecallHit = {
    candidateId: allowed.candidateId,
    fingerprint: projectText(allowed.fingerprint, exposure, "fingerprint", truncation),
    timestamp: allowed.timestamp,
    exitCode: allowed.exitCode,
    origin: allowed.origin,
    signature: projectSignature(allowed.signature, exposure, "signature", truncation),
    hasFix: allowed.hasFix,
    command: projectText(allowed.command, exposure, "command", truncation),
    truncatedFields: truncation.fields,
  };
  if (allowed.fixCommand !== undefined) projected.fixCommand = projectText(allowed.fixCommand, exposure, "fixCommand", truncation);
  if (exposure === "raw") {
    projected.cwd = projectText(allowed.cwd, exposure, "cwd", truncation);
    projected.excerpt = projectText(allowed.excerpt, exposure, "excerpt", truncation);
    projected.rawRecord = {
      failure: cloneFailure(failure, exposure, truncation),
      ...(hit.fix === undefined ? {} : { fix: cloneFix(hit.fix, exposure, truncation) }),
    };
  }
  return projected;
}

function boundedStringArray(value: unknown, maximum = MAX_NESTED_ITEMS): string[] | undefined {
  try {
    if (!Array.isArray(value)) return undefined;
    const length = value.length;
    if (!Number.isSafeInteger(length) || length < 0) return undefined;
    if (length > maximum) return undefined;
    const output: string[] = [];
    let bytes = 0;
    for (let index = 0; index < length; index += 1) {
      const item = value[index];
      if (typeof item !== "string") return undefined;
      if (item.length > MAX_FIELD_BYTES * 2) return undefined;
      const boundedItem = item.length > MAX_FIELD_BYTES
        ? truncateUtf8(item, MAX_FIELD_BYTES * 2).value
        : item;
      const itemBytes = Buffer.byteLength(boundedItem, "utf8");
      if (bytes + itemBytes > MAX_NESTED_BYTES) return undefined;
      bytes += itemBytes;
      output.push(boundedItem);
    }
    return output;
  } catch {
    return undefined;
  }
}

function boundedSourceString(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  if (value.length > MAX_FIELD_BYTES * 2) return undefined;
  if (Buffer.byteLength(value, "utf8") > MAX_FIELD_BYTES * 2) return undefined;
  return value;
}

function snapshotSourceFailure(value: unknown, now: number): FailureRecord | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const kind = raw.kind;
  if (kind !== "failure") return undefined;
  const id = boundedSourceString(raw.id);
  if (id === undefined || id.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(id)) return undefined;
  const ts = raw.ts;
  if (!isSafeNonNegativeInteger(ts) || ts > now) return undefined;
  const cwd = boundedSourceString(raw.cwd);
  if (cwd === undefined) return undefined;
  const cmd = boundedSourceString(raw.cmd);
  if (cmd === undefined) return undefined;
  const exitCode = raw.exitCode;
  if (typeof exitCode !== "number" || !Number.isSafeInteger(exitCode)) return undefined;
  const fingerprint = boundedSourceString(raw.fingerprint);
  if (fingerprint === undefined) return undefined;
  const signature = boundedStringArray(raw.signature);
  if (signature === undefined) return undefined;
  const excerpt = boundedSourceString(raw.excerpt);
  if (excerpt === undefined) return undefined;
  const origin = raw.origin;
  if (origin !== undefined && origin !== "run" && origin !== "hook" && origin !== "watch" && origin !== "agent") return undefined;
  return {
    kind: "failure", id, ts, cwd, cmd, exitCode, fingerprint, signature, excerpt,
    ...(origin === undefined ? {} : { origin: origin as FailureOrigin }),
  };
}

function snapshotSourceFix(value: unknown, now: number): FixRecord | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const kind = raw.kind;
  if (kind !== "fix") return undefined;
  const id = boundedSourceString(raw.id);
  if (id === undefined || id.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(id)) return undefined;
  const ts = raw.ts;
  if (!isSafeNonNegativeInteger(ts) || ts > now) return undefined;
  const cwd = boundedSourceString(raw.cwd);
  if (cwd === undefined) return undefined;
  const cmd = boundedSourceString(raw.cmd);
  if (cmd === undefined) return undefined;
  const failureIds = boundedStringArray(raw.failureIds);
  if (failureIds === undefined) return undefined;
  return { kind: "fix", id, ts, cwd, cmd, failureIds };
}

function snapshotSourceHit(value: unknown, now: number): SourceHit | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const failure = snapshotSourceFailure(raw.failure, now);
  if (failure === undefined) return undefined;
  const fixValue = raw.fix;
  if (fixValue === undefined) return { failure };
  const fix = snapshotSourceFix(fixValue, now);
  if (fix === undefined) return undefined;
  return { failure, fix };
}

function normalizeSourceHit(value: unknown, now: number): SourceHit | undefined {
  try {
    return snapshotSourceHit(value, now);
  } catch {
    return undefined;
  }
}

function sourceScoreForAi(value: unknown): number | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const score = (value as Record<string, unknown>).score;
  return typeof score === "number" && Number.isFinite(score) ? score : undefined;
}

interface ProjectedHitsResult {
  items: ProjectedRecallHit[];
  truncated: boolean;
  aiHits: RecallHit[];
  aiCandidateIds: string[];
}

function projectHits(
  hits: readonly SourceHit[],
  exposure: Exposure,
  now: number,
  collectAi = false,
  candidateIds?: readonly string[],
): ProjectedHitsResult {
  const items: ProjectedRecallHit[] = [];
  let truncated = false;
  let serializedItemBytes = 0;
  const responsePrefix = Buffer.byteLength(JSON.stringify({ exposure, items: [] }).replace("[]}", "["), "utf8");
  const responseBytes = (truncatedValue: boolean, additional = 0, includeComma = false): number => {
    const suffix = `],"truncated":${truncatedValue ? "true" : "false"}}`;
    return responsePrefix + serializedItemBytes + additional + (includeComma ? 1 : 0) + Buffer.byteLength(suffix, "utf8");
  };
  const aiHits: RecallHit[] = [];
  const aiCandidateIds: string[] = [];
  let aiPrefixOpen = collectAi;
  let inputLength = 0;
  let inputTruncated = false;
  let validatedCandidateIds: readonly string[] | undefined;
  try {
    if (!Array.isArray(hits) || !Number.isSafeInteger(hits.length) || hits.length < 0) {
      return { items, truncated: true, aiHits, aiCandidateIds };
    }
    if (candidateIds !== undefined) {
      validatedCandidateIds = validateRecallCandidateIds(candidateIds, hits.length);
      if (validatedCandidateIds === undefined) return { items, truncated: true, aiHits, aiCandidateIds };
    }
    inputTruncated = hits.length > MAX_KNOWLEDGE_HIT_INPUTS;
    inputLength = Math.min(hits.length, MAX_KNOWLEDGE_HIT_INPUTS);
  } catch {
    return { items, truncated: true, aiHits, aiCandidateIds };
  }
  truncated = inputTruncated;
  let workBytes = 0;
  for (let index = 0; index < inputLength; index += 1) {
    if (workBytes > PROJECTION_WORK_BUDGET_BYTES - PROJECTION_WORK_ITEM_BYTES) {
      truncated = true;
      aiPrefixOpen = false;
      break;
    }
    let sourceValue: unknown;
    try {
      sourceValue = hits[index];
      workBytes += PROJECTION_WORK_ITEM_BYTES;
    } catch {
      truncated = true;
      aiPrefixOpen = false;
      break;
    }
    try {
      const hit = normalizeSourceHit(sourceValue, now);
      if (hit === undefined) {
        truncated = true;
        aiPrefixOpen = false;
        continue;
      }
      workBytes += Math.max(0, projectionWorkBytes(hit) - PROJECTION_WORK_ITEM_BYTES);
      const item = projectHit(hit, exposure, validatedCandidateIds?.[index] ?? `c${index + 1}`);
      const serialized = JSON.stringify(item);
      const itemBytes = Buffer.byteLength(serialized, "utf8");
      if (responseBytes(truncated, itemBytes, items.length > 0) > MAX_RESPONSE_BYTES) {
        truncated = true;
        continue;
      }
      items.push(item);
      serializedItemBytes += itemBytes + (items.length > 1 ? 1 : 0);
      if (collectAi && aiHits.length < 5) {
        if (!aiPrefixOpen) continue;
        let score: number | undefined;
        try { score = sourceScoreForAi(sourceValue); } catch { score = undefined; }
        if (score !== undefined) {
          aiHits.push({ failure: hit.failure, ...(hit.fix === undefined ? {} : { fix: hit.fix }), score });
          aiCandidateIds.push(item.candidateId);
        } else aiPrefixOpen = false;
      }
    } catch {
      // Custom MemoryQueries are untrusted at the MCP boundary.
      truncated = true;
      aiPrefixOpen = false;
    }
  }
  return { items, truncated, aiHits, aiCandidateIds };
}

export function projectRecallHits(hits: readonly RecallHit[], exposure: Exposure, now = Date.now()): ProjectedRecallResponse {
  const items = projectHits(hits, exposure, now);
  return { exposure, items: items.items, truncated: items.truncated };
}

export interface ProjectedRecallAiResponse {
  response: ProjectedRecallResponse;
  hits: readonly RecallHit[];
  candidateIds: readonly string[];
}

export function projectRecallHitsWithIds(
  hits: readonly RecallHit[],
  candidateIds: readonly string[],
  exposure: Exposure,
  now = Date.now(),
): ProjectedRecallResponse {
  const projected = projectHits(hits, exposure, now, false, candidateIds);
  return { exposure, items: projected.items, truncated: projected.truncated };
}

/** Project deterministic recall and return only validated items that fit the final response. */
export function projectRecallHitsForAi(
  hits: readonly RecallHit[],
  exposure: Exposure,
  now = Date.now(),
): ProjectedRecallAiResponse {
  const projected = projectHits(hits, exposure, now, true);
  return {
    response: { exposure, items: projected.items, truncated: projected.truncated },
    hits: projected.aiHits,
    candidateIds: projected.aiCandidateIds,
  };
}

export function projectRecentFailures(hits: readonly RecentFailureHit[], exposure: Exposure, now = Date.now()): ProjectedRecentResponse {
  const items = projectHits(hits, exposure, now);
  return { exposure, items: items.items, truncated: items.truncated };
}
