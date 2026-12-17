import { Buffer } from "node:buffer";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync } from "node:fs";
import { describeMemoryCoverage } from "../core/coverage.js";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "../core/fs-safety.js";
import {
  isCompleteMemoryCoverage,
  isSafeNonNegativeInteger,
  loadMemoryChecked,
  MAX_EXPECTED_COMMAND_CODE_POINTS,
  MAX_GIT_SNAPSHOT_CHARS,
  MAX_MEMORY_FILE_BYTES,
  MAX_MEMORY_LINE_BYTES,
  parseMemoryRecord,
  type GitAnchor,
  type MemoryCoverage,
  type MemoryRecord,
  type RationaleRecord,
} from "../core/memory-read.js";
import { withMemoryTransaction } from "../core/memory.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import { resolveRockyPaths, type RockyPaths } from "../core/state-paths.js";
import { redactText } from "../mcp/privacy.js";
import { detail, isVerbose, say } from "../ui/rocky.js";
import { CliUsageError, reportCliUsage } from "./cli-args.js";

export const MAX_IMPORT_LINE_BYTES = MAX_MEMORY_LINE_BYTES;
export const MAX_IMPORT_TOTAL_BYTES = MAX_MEMORY_FILE_BYTES;
const READ_CHUNK_BYTES = 64 * 1024;
const MAX_REPORTED_REJECTIONS = 20;
const IMPORT_USAGE = "rocky import [<file>|-] [--apply] [--json]";

const VALID_FAILURE_ORIGINS = new Set(["run", "hook", "watch", "agent"]);
const VALID_AGENT_VENDORS = new Set([
  "claude-code", "codex", "gemini-cli", "cursor", "copilot-cli",
  "vscode", "opencode", "pi", "omp", "generic",
]);
const STAMP_CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/u;

export interface ImportRejection {
  line: number;
  reason: string;
}

export interface ImportSummary {
  mode: "dry-run" | "apply";
  added: number;
  duplicate: number;
  invalid: number;
  redacted: number;
  rejections: ImportRejection[];
}

export interface ImportCommandDeps {
  paths?: RockyPaths;
  say?: (line: string) => void;
  out?: (line: string) => void;
  stdout?: (line: string) => void;
  stdin?: AsyncIterable<Buffer | string>;
  stdinIsTTY?: boolean;
  maxLineBytes?: number;
  maxTotalBytes?: number;
  rockyHome?: string;
}

interface ParsedImportArgs {
  source: { kind: "file"; path: string } | { kind: "stdin" };
  apply: boolean;
  json: boolean;
}

function parseImportArgs(argv: readonly string[], stdinIsTTY: boolean): ParsedImportArgs {
  let apply = false;
  let json = false;
  let filePath: string | undefined;
  let explicitStdin = false;
  let terminated = false;

  for (const token of argv) {
    if (!terminated && token === "--") {
      terminated = true;
      continue;
    }
    if (!terminated && token === "--apply") {
      if (apply) throw new CliUsageError("unexpected option: --apply", IMPORT_USAGE);
      apply = true;
      continue;
    }
    if (!terminated && token === "--json") {
      if (json) throw new CliUsageError("unexpected option: --json", IMPORT_USAGE);
      json = true;
      continue;
    }
    if (!terminated && token === "-") {
      if (explicitStdin || filePath !== undefined) {
        throw new CliUsageError(`unexpected argument: ${token}`, IMPORT_USAGE);
      }
      explicitStdin = true;
      continue;
    }
    if (!terminated && token.startsWith("-")) {
      throw new CliUsageError(`unexpected option: ${token}`, IMPORT_USAGE);
    }
    if (explicitStdin || filePath !== undefined) {
      throw new CliUsageError(`unexpected argument: ${token}`, IMPORT_USAGE);
    }
    if (token.length === 0) {
      throw new CliUsageError("import path must not be empty", IMPORT_USAGE);
    }
    filePath = token;
  }

  if (filePath !== undefined) {
    return { source: { kind: "file", path: filePath }, apply, json };
  }
  if (explicitStdin) {
    return { source: { kind: "stdin" }, apply, json };
  }
  if (!stdinIsTTY) {
    return { source: { kind: "stdin" }, apply, json };
  }
  throw new CliUsageError("import needs a JSONL file path or piped stdin", IMPORT_USAGE);
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStrictAgentStamp(value: unknown): boolean {
  if (!isPlainObject(value)) return false;
  if (typeof value.vendor !== "string" || !VALID_AGENT_VENDORS.has(value.vendor)) return false;
  const validStamp = (field: unknown): boolean =>
    typeof field === "string" && field.length >= 1 && field.length <= 128 && !STAMP_CONTROL_CHARS.test(field);
  if (!validStamp(value.session)) return false;
  if (value.agentId !== undefined && !validStamp(value.agentId)) return false;
  if (value.toolUseId !== undefined && !validStamp(value.toolUseId)) return false;
  return true;
}

/**
 * Strictly validate one parsed JSON value against Rocky's native ledger schema.
 * Rejects malformed optional fields that the lenient durable reader normally
 * tolerates for backward compatibility.
 */
function validateNativeRecord(raw: unknown): { record: MemoryRecord } | { error: string } {
  if (!isPlainObject(raw)) {
    return { error: "expected a JSON object" };
  }
  if (typeof raw.kind !== "string" || raw.kind.length === 0) {
    return { error: "missing or invalid record kind" };
  }
  if (raw.kind === "failure") {
    if (raw.origin !== undefined && (typeof raw.origin !== "string" || !VALID_FAILURE_ORIGINS.has(raw.origin))) {
      return { error: "invalid failure origin" };
    }
    if (raw.agent !== undefined && !isStrictAgentStamp(raw.agent)) {
      return { error: "invalid agent metadata" };
    }
  } else if (raw.kind === "fix" || raw.kind === "association") {
    if (raw.agent !== undefined && !isStrictAgentStamp(raw.agent)) {
      return { error: "invalid agent metadata" };
    }
  } else if (raw.kind === "note") {
    if (!isSafeNonNegativeInteger(raw.line)) {
      return { error: "invalid note line number" };
    }
  }

  const parsed = parseMemoryRecord(raw);
  if (parsed === undefined) {
    return { error: "invalid Rocky record schema" };
  }
  if (parsed.kind === "rationale" && parsed.anchorCorrupt === true) {
    return { error: "malformed rationale anchors or citations" };
  }
  return { record: parsed };
}

function redactField(value: string, rockyHome: string | undefined, track: { changed: boolean }): string {
  const next = rockyHome === undefined ? redactText(value) : redactText(value, rockyHome);
  if (next !== value) track.changed = true;
  return next;
}

function redactNonEmptyField(value: string, rockyHome: string | undefined, track: { changed: boolean }): string {
  const next = redactField(value, rockyHome, track);
  if (next.length > 0) return next;
  track.changed = true;
  return "[redacted]";
}

function redactPathField(value: string, track: { changed: boolean }): string {
  const next = redactSecretsAtBoundary(value);
  if (next !== value) track.changed = true;
  return next;
}

function redactGitAnchor(git: GitAnchor | undefined, rockyHome: string | undefined, track: { changed: boolean }): GitAnchor | undefined {
  if (git === undefined) return undefined;
  let snapshot = git.snapshot;
  if (snapshot !== undefined) {
    const redacted = redactField(snapshot, rockyHome, track);
    snapshot = redacted.length > 0 ? redacted.slice(0, MAX_GIT_SNAPSHOT_CHARS) : undefined;
    if (snapshot !== git.snapshot) track.changed = true;
  }
  if (git.base === undefined && git.dirty === undefined && snapshot === undefined) return undefined;
  return {
    ...(git.base === undefined ? {} : { base: git.base }),
    ...(git.dirty === undefined ? {} : { dirty: git.dirty }),
    ...(snapshot === undefined ? {} : { snapshot }),
  };
}

function stripReadOnlyRationaleFields(record: RationaleRecord): RationaleRecord {
  if (record.anchorCorrupt !== true) return record;
  const { anchorCorrupt: _ignored, ...persisted } = record;
  return persisted;
}

/**
 * Apply `redactText` to free-text payload fields while preserving structural
 * identifiers (IDs, fingerprints, links, hashes) and repo-relative paths.
 */
function redactRecord(record: MemoryRecord, rockyHome: string | undefined): { record: MemoryRecord; redacted: boolean } {
  const track = { changed: false };
  switch (record.kind) {
    case "failure": {
      const { resolvedBy: _readTimeOnly, ...base } = record;
      const next: MemoryRecord = {
        ...base,
        cwd: redactPathField(base.cwd, track),
        cmd: redactField(base.cmd, rockyHome, track),
        signature: base.signature.map((line) => redactField(line, rockyHome, track)),
        excerpt: redactField(base.excerpt, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "fix": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        cmd: redactField(record.cmd, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "association": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        cmd: redactField(record.cmd, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "note": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        cmd: redactField(record.cmd, rockyHome, track),
        file: redactPathField(record.file, track),
        subject: redactField(record.subject, rockyHome, track),
        answer: redactField(record.answer, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "triple": {
      const files = record.mechanism.files.map((file) => ({
        ...file,
        path: redactPathField(file.path, track),
        props: file.props.map((prop) => redactField(prop, rockyHome, track)),
        ...(file.excerpt === undefined ? {} : { excerpt: redactField(file.excerpt, rockyHome, track) }),
      }));
      const intent = record.intent === undefined
        ? undefined
        : { text: redactField(record.intent.text, rockyHome, track) };
      const rationale = record.rationale === undefined
        ? undefined
        : {
          text: redactField(record.rationale.text, rockyHome, track),
          tags: record.rationale.tags.map((tag) => redactField(tag, rockyHome, track)),
          source: record.rationale.source,
        };
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        ...(intent === undefined ? {} : { intent }),
        ...(rationale === undefined ? {} : { rationale }),
        mechanism: {
          ...record.mechanism,
          files,
        },
      };
      return { record: next, redacted: track.changed };
    }
    case "rationale": {
      const clean = stripReadOnlyRationaleFields(record);
      const excerpt = redactNonEmptyField(clean.excerpt, rockyHome, track);
      let expectedCommand: string | undefined;
      if (clean.expectedCommand !== undefined) {
        const redactedCmd = redactField(clean.expectedCommand, rockyHome, track);
        const bounded = [...redactedCmd].slice(0, MAX_EXPECTED_COMMAND_CODE_POINTS).join("");
        if (bounded.length > 0) expectedCommand = bounded;
      }
      const git = redactGitAnchor(clean.git, rockyHome, track);
      const pointer = clean.pointer === undefined
        ? undefined
        : {
          ...(clean.pointer.logPath === undefined ? {} : { logPath: redactPathField(clean.pointer.logPath, track) }),
          ...(clean.pointer.sessionId === undefined ? {} : { sessionId: clean.pointer.sessionId }),
          ...(clean.pointer.turnRef === undefined ? {} : { turnRef: clean.pointer.turnRef }),
        };
      const { expectedCommand: _oldCmd, git: _oldGit, pointer: _oldPtr, ...rest } = clean;
      const next: MemoryRecord = {
        ...rest,
        cwd: redactPathField(rest.cwd, track),
        excerpt,
        ...(expectedCommand === undefined ? {} : { expectedCommand }),
        ...(pointer === undefined ? {} : { pointer }),
        ...(git === undefined ? {} : { git }),
      };
      return { record: next, redacted: track.changed };
    }
    case "explain": {
      const git = redactGitAnchor(record.git, rockyHome, track);
      let snippet: string | undefined;
      if (record.snippet !== undefined) {
        const redactedSnippet = redactField(record.snippet, rockyHome, track);
        if (redactedSnippet.length > 0) snippet = redactedSnippet;
      }
      const { snippet: _oldSnippet, git: _oldGit, ...rest } = record;
      const next: MemoryRecord = {
        ...rest,
        cwd: redactPathField(rest.cwd, track),
        path: redactPathField(rest.path, track),
        code: redactNonEmptyField(rest.code, rockyHome, track),
        business: redactNonEmptyField(rest.business, rockyHome, track),
        ...(snippet === undefined ? {} : { snippet }),
        ...(git === undefined ? {} : { git }),
      };
      return { record: next, redacted: track.changed };
    }
    case "invariant_touch": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        path: redactPathField(record.path, track),
        invariant: redactNonEmptyField(record.invariant, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "guard": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
        cmd: redactNonEmptyField(record.cmd, rockyHome, track),
        rule: redactNonEmptyField(record.rule, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "alias": {
      const next: MemoryRecord = {
        ...record,
        alias: redactNonEmptyField(record.alias, rockyHome, track),
        concept: redactNonEmptyField(record.concept, rockyHome, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "brief_run": {
      const next: MemoryRecord = {
        ...record,
        cwd: redactPathField(record.cwd, track),
      };
      return { record: next, redacted: track.changed };
    }
    case "lifecycle":
      return { record, redacted: false };
  }
}

interface ParsedInputStream {
  candidates: Array<{ line: number; record: MemoryRecord; redacted: boolean }>;
  rejections: ImportRejection[];
  error?: string;
}

class BoundedJsonlProcessor {
  readonly candidates: Array<{ line: number; record: MemoryRecord; redacted: boolean }> = [];
  readonly rejections: ImportRejection[] = [];
  private lineNumber = 1;
  private lineChunks: Buffer[] = [];
  private lineBytes = 0;
  private lineOversized = false;
  private totalBytes = 0;
  private overflowError: string | undefined;

  constructor(
    private readonly maxLineBytes: number,
    private readonly maxTotalBytes: number,
    private readonly rockyHome: string | undefined,
  ) {}

  get error(): string | undefined {
    return this.overflowError;
  }

  push(chunk: Buffer): boolean {
    if (this.overflowError !== undefined) return false;
    this.totalBytes += chunk.byteLength;
    if (this.totalBytes > this.maxTotalBytes) {
      this.overflowError = `Input exceeds maximum size (${this.maxTotalBytes} bytes).`;
      this.lineChunks.length = 0;
      return false;
    }

    let pos = 0;
    const len = chunk.byteLength;
    while (pos < len) {
      const newline = chunk.indexOf(0x0a, pos);
      const partEnd = newline < 0 ? len : newline;
      const partBytes = partEnd - pos;
      if (!this.lineOversized) {
        this.lineBytes += partBytes;
        if (this.lineBytes > this.maxLineBytes) {
          this.lineOversized = true;
          this.lineChunks.length = 0;
        } else if (partBytes > 0) {
          this.lineChunks.push(Buffer.from(chunk.subarray(pos, partEnd)));
        }
      }
      if (newline < 0) break;
      this.finishLine();
      pos = newline + 1;
    }
    return true;
  }

  finish(): void {
    if (this.overflowError !== undefined) return;
    if (this.lineBytes > 0 || this.lineOversized) {
      this.finishLine();
    }
  }

  private finishLine(): void {
    const currentLine = this.lineNumber;
    this.lineNumber += 1;

    if (this.lineOversized || this.lineBytes > this.maxLineBytes) {
      this.rejections.push({
        line: currentLine,
        reason: `exceeds maximum line size (${this.maxLineBytes} bytes)`,
      });
      this.resetLine();
      return;
    }

    if (this.lineBytes === 0) {
      this.resetLine();
      return;
    }

    const rawBuffer = this.lineChunks.length === 1
      ? this.lineChunks[0]!
      : Buffer.concat(this.lineChunks, this.lineBytes);
    this.resetLine();

    let decoded = rawBuffer.toString("utf8");
    if (currentLine === 1 && decoded.startsWith("\ufeff")) {
      decoded = decoded.slice(1);
    }
    const trimmed = decoded.trim();
    if (trimmed.length === 0) return;

    let parsedJson: unknown;
    try {
      parsedJson = JSON.parse(trimmed);
    } catch {
      this.rejections.push({ line: currentLine, reason: "invalid JSON" });
      return;
    }

    const validated = validateNativeRecord(parsedJson);
    if ("error" in validated) {
      this.rejections.push({ line: currentLine, reason: validated.error });
      return;
    }

    const { record: redactedRecord, redacted } = redactRecord(validated.record, this.rockyHome);
    const rechecked = parseMemoryRecord(redactedRecord);
    if (rechecked === undefined || (rechecked.kind === "rationale" && rechecked.anchorCorrupt === true)) {
      this.rejections.push({ line: currentLine, reason: "record became invalid after redaction" });
      return;
    }

    const serializedBytes = Buffer.byteLength(`${JSON.stringify(rechecked)}\n`, "utf8");
    if (serializedBytes > MAX_MEMORY_LINE_BYTES) {
      this.rejections.push({
        line: currentLine,
        reason: `exceeds maximum line size (${MAX_MEMORY_LINE_BYTES} bytes)`,
      });
      return;
    }

    this.candidates.push({ line: currentLine, record: rechecked, redacted });
  }

  private resetLine(): void {
    this.lineChunks.length = 0;
    this.lineBytes = 0;
    this.lineOversized = false;
  }
}

function readJsonlFile(
  filePath: string,
  maxLineBytes: number,
  maxTotalBytes: number,
  rockyHome: string | undefined,
): ParsedInputStream {
  const processor = new BoundedJsonlProcessor(maxLineBytes, maxTotalBytes, rockyHome);
  let fd = -1;
  try {
    const before = lstatSync(filePath, { bigint: true });
    if (!regularDescriptorSafe(before)) {
      return { candidates: [], rejections: [], error: "Import source must be a regular file." };
    }
    if (before.size > BigInt(maxTotalBytes)) {
      return { candidates: [], rejections: [], error: `Input exceeds maximum size (${maxTotalBytes} bytes).` };
    }
    fd = openSync(filePath, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    const opened = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(before, opened)) {
      return { candidates: [], rejections: [], error: "Import source must be a regular file." };
    }
    if (opened.size > BigInt(maxTotalBytes)) {
      return { candidates: [], rejections: [], error: `Input exceeds maximum size (${maxTotalBytes} bytes).` };
    }

    const buf = Buffer.allocUnsafe(READ_CHUNK_BYTES);
    for (;;) {
      const count = readSync(fd, buf, 0, buf.byteLength, null);
      if (count <= 0) break;
      if (!processor.push(buf.subarray(0, count))) break;
    }
    if (processor.error !== undefined) {
      return { candidates: [], rejections: [], error: processor.error };
    }
    const after = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(before, after)) {
      return { candidates: [], rejections: [], error: "Import source changed while reading." };
    }
    processor.finish();
    return { candidates: processor.candidates, rejections: processor.rejections };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT") {
      return { candidates: [], rejections: [], error: "Import file not found." };
    }
    if (code === "ELOOP") {
      return { candidates: [], rejections: [], error: "Import source must be a regular file." };
    }
    return { candidates: [], rejections: [], error: "Could not read import file." };
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
  }
}

async function readJsonlStdin(
  stream: AsyncIterable<Buffer | string>,
  maxLineBytes: number,
  maxTotalBytes: number,
  rockyHome: string | undefined,
): Promise<ParsedInputStream> {
  const processor = new BoundedJsonlProcessor(maxLineBytes, maxTotalBytes, rockyHome);
  try {
    for await (const chunk of stream) {
      const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, "utf8");
      if (!processor.push(buffer)) break;
    }
  } catch {
    return { candidates: [], rejections: [], error: "Could not read JSONL from stdin." };
  }
  if (processor.error !== undefined) {
    return { candidates: [], rejections: [], error: processor.error };
  }
  processor.finish();
  return { candidates: processor.candidates, rejections: processor.rejections };
}

function coverageLine(value: MemoryCoverage, recordCount: number): string {
  const words = describeMemoryCoverage(value, recordCount, { counts: false });
  if (!isVerbose() && words !== undefined) return words;
  return `memory coverage incomplete: version ${value.version}; scanned ${value.scanned}; skipped ${value.skipped}; truncated ${value.truncated}; bytes ${value.bytesScanned}/${value.bytesTotal}${value.reason === undefined ? "" : `; reason ${value.reason}`}`;
}

function reportSummary(
  summary: ImportSummary,
  json: boolean,
  speak: (line: string) => void,
  support: (line: string) => void,
  stdout: (line: string) => void,
): number {
  if (json) {
    stdout(JSON.stringify(summary));
    return summary.invalid > 0 ? 1 : 0;
  }

  const dupWord = summary.duplicate === 1 ? "duplicate" : "duplicates";
  if (summary.mode === "dry-run") {
    const suffix = summary.added > 0 ? " Re-run with --apply to write to memory." : "";
    speak(`Dry run: ${summary.added} would be added, ${summary.duplicate} ${dupWord}, ${summary.invalid} invalid.${suffix}`);
  } else {
    const recordWord = summary.added === 1 ? "record" : "records";
    speak(`Imported ${summary.added} ${recordWord} (${summary.duplicate} ${dupWord}, ${summary.invalid} invalid).`);
  }

  if (summary.redacted > 0) {
    support(`Redacted sensitive content in ${summary.redacted} ${summary.redacted === 1 ? "record" : "records"}.`);
  }

  const displayed = summary.rejections.slice(0, MAX_REPORTED_REJECTIONS);
  for (const rejection of displayed) {
    support(`  line ${rejection.line}: ${rejection.reason}`);
  }
  if (summary.rejections.length > MAX_REPORTED_REJECTIONS) {
    const omitted = summary.rejections.length - MAX_REPORTED_REJECTIONS;
    support(`  ... and ${omitted} more invalid ${omitted === 1 ? "line" : "lines"}.`);
  }

  return summary.invalid > 0 ? 1 : 0;
}

export async function importCommand(argv: string[], deps: ImportCommandDeps = {}): Promise<number> {
  const speak = deps.say ?? say;
  const support = deps.out ?? detail;
  const stdout = deps.stdout ?? console.log;
  const stdinIsTTY = deps.stdinIsTTY ?? (deps.stdin === undefined ? process.stdin.isTTY === true : false);

  let parsedArgs: ParsedImportArgs;
  try {
    parsedArgs = parseImportArgs(argv, stdinIsTTY);
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }

  const maxLineBytes = deps.maxLineBytes ?? MAX_IMPORT_LINE_BYTES;
  const maxTotalBytes = deps.maxTotalBytes ?? MAX_IMPORT_TOTAL_BYTES;
  const paths = deps.paths ?? resolveRockyPaths();
  const rockyHome = deps.rockyHome;

  const streamResult = parsedArgs.source.kind === "file"
    ? readJsonlFile(parsedArgs.source.path, maxLineBytes, maxTotalBytes, rockyHome)
    : await readJsonlStdin(deps.stdin ?? process.stdin, maxLineBytes, maxTotalBytes, rockyHome);

  if (streamResult.error !== undefined) {
    if (parsedArgs.json) {
      stdout(JSON.stringify({ error: streamResult.error }));
    } else {
      speak(streamResult.error);
    }
    return 1;
  }

  if (!parsedArgs.apply) {
    const existing = loadMemoryChecked(paths.memory);
    if (!existing.complete || !isCompleteMemoryCoverage(existing.coverage)) {
      const message = "Memory coverage is incomplete. Nothing was imported, because duplicates could not be checked reliably.";
      if (parsedArgs.json) {
        stdout(JSON.stringify({ error: message }));
      } else {
        speak(message);
        support(coverageLine(existing.coverage, existing.records.length));
      }
      return 1;
    }

    const seenIds = new Set(existing.records.map((record) => record.id));
    let added = 0;
    let duplicate = 0;
    let redacted = 0;
    for (const candidate of streamResult.candidates) {
      if (seenIds.has(candidate.record.id)) {
        duplicate += 1;
        continue;
      }
      seenIds.add(candidate.record.id);
      added += 1;
      if (candidate.redacted) redacted += 1;
    }

    return reportSummary(
      {
        mode: "dry-run",
        added,
        duplicate,
        invalid: streamResult.rejections.length,
        redacted,
        rejections: streamResult.rejections,
      },
      parsedArgs.json,
      speak,
      support,
      stdout,
    );
  }

  // Apply mode: deduplicate and append inside the memory transaction lock.
  // Never touches .rocky/invariants.md.
  const txOutcome = withMemoryTransaction<{
    ok: true;
    added: number;
    duplicate: number;
    redacted: number;
  } | {
    ok: false;
    message: string;
    coverage?: MemoryCoverage;
    recordCount?: number;
  }>((transaction) => {
    if (!transaction.complete || !isCompleteMemoryCoverage(transaction.coverage)) {
      return {
        ok: false,
        message: "Memory coverage is incomplete. Nothing was imported, because duplicates could not be checked reliably.",
        coverage: transaction.coverage,
        recordCount: transaction.records.length,
      };
    }

    const seenIds = new Set(transaction.records.map((record) => record.id));
    const toAppend: MemoryRecord[] = [];
    let duplicate = 0;
    let redacted = 0;

    for (const candidate of streamResult.candidates) {
      if (seenIds.has(candidate.record.id)) {
        duplicate += 1;
        continue;
      }
      seenIds.add(candidate.record.id);
      toAppend.push(candidate.record);
      if (candidate.redacted) redacted += 1;
    }

    if (toAppend.length > 0 && !transaction.canAppendComplete(toAppend)) {
      return {
        ok: false,
        message: "Import would exceed Rocky memory capacity limits. Nothing was written.",
      };
    }

    for (const record of toAppend) {
      transaction.append(record);
    }

    return {
      ok: true,
      added: toAppend.length,
      duplicate,
      redacted,
    };
  }, paths);

  if (!txOutcome.ok) {
    if (parsedArgs.json) {
      stdout(JSON.stringify({ error: txOutcome.message }));
    } else {
      speak(txOutcome.message);
      if (txOutcome.coverage !== undefined) {
        support(coverageLine(txOutcome.coverage, txOutcome.recordCount ?? 0));
      }
    }
    return 1;
  }

  return reportSummary(
    {
      mode: "apply",
      added: txOutcome.added,
      duplicate: txOutcome.duplicate,
      invalid: streamResult.rejections.length,
      redacted: txOutcome.redacted,
      rejections: streamResult.rejections,
    },
    parsedArgs.json,
    speak,
    support,
    stdout,
  );
}
