import {
  closeSync,
  fchmodSync,
  fstatSync,
  fsyncSync,
  lstatSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { randomBytes } from "node:crypto";
import { createRequire } from "node:module";
import { basename, dirname, join, resolve } from "node:path";
import {
  atomicWriteBytesIfUnchanged,
  inspectFileTransaction,
  mutationGuardUnchanged,
  pathExists,
  pruneSupersededTransactions,
  recoverFileTransaction,
  requireMutationGuard,
  syncParentDirectory,
} from "./file-transaction.js";
import type {
  BytesReadResult,
  ConditionalBytesWriteResult,
  FileIdentity,
  FileTransactionInspectionResult,
  FileTransactionRecoveryResult,
} from "./file-transaction.js";

export type JsonReadResult =
  | { status: "missing"; value: Record<string, unknown> }
  | { status: "valid"; value: Record<string, unknown>; bytes: Buffer; mode?: number; identity?: FileIdentity }
  | { status: "invalid"; reason?: "read"; error: string };

/**
 * Opaque authority to mutate a previously validated filesystem topology.
 * This closes observable check/use windows, but Node has no portable way to
 * make the final identity check and following namespace syscall indivisible.
 */
export interface JsonMutationGuard {
  unchanged(): boolean;
}

class JsonMutationGuardChangedError extends Error {}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

const loadJsoncParser = () => createRequire(import.meta.url)("jsonc-parser") as typeof import("jsonc-parser");
const JSONC_OPTIONS = { allowTrailingComma: true };

function errorCode(error: unknown): string | undefined {
  return isObject(error) && typeof error.code === "string" ? error.code : undefined;
}

/** Strict JSON read: comments make the file invalid. */
export function readJsonObject(path: string): JsonReadResult {
  return readObject(path, JSON.parse);
}

export function readJsoncObject(path: string): JsonReadResult {
  const { getNodeValue, parseTree } = loadJsoncParser();
  return readObject(path, (text) => {
    const errors: NonNullable<Parameters<typeof parseTree>[1]> = [];
    const root = parseTree(text.replace(/^\uFEFF/u, ""), errors, JSONC_OPTIONS);
    if (errors.length > 0) throw new Error("JSON config is invalid");
    return root === undefined ? undefined : getNodeValue(root);
  });
}

function readConfigBytes(path: string): BytesReadResult | Extract<JsonReadResult, { status: "invalid" }> {
  let bytes: Buffer;
  let metadata: ReturnType<typeof lstatSync>;
  try {
    const before = lstatSync(path);
    if (!before.isFile() || before.isSymbolicLink()) {
      return { status: "invalid", reason: "read", error: "Unable to read JSON config metadata" };
    }
    bytes = readFileSync(path);
    const after = lstatSync(path);
    if (!after.isFile() || after.isSymbolicLink()
      || after.dev !== before.dev
      || after.ino !== before.ino) {
      return { status: "invalid", reason: "read", error: "Unable to read JSON config metadata" };
    }
    metadata = after;
  } catch (error) {
    return errorCode(error) === "ENOENT"
      ? { status: "missing" }
      : { status: "invalid", reason: "read", error: "Unable to read JSON config" };
  }
  return { status: "valid", bytes, mode: metadata.mode & 0o777, identity: { dev: metadata.dev, ino: metadata.ino } };
}

function readObject(path: string, parse: (text: string) => unknown): JsonReadResult {
  const snapshot = readConfigBytes(path);
  if (snapshot.status === "missing") return { status: "missing", value: {} };
  if (snapshot.status === "invalid") return snapshot;

  let value: unknown;
  try {
    const text = snapshot.bytes.toString("utf8");
    value = parse(text);
  } catch {
    return { status: "invalid", error: "JSON config is invalid" };
  }
  if (!isObject(value)) {
    return { status: "invalid", error: "JSON config root must be an object" };
  }

  const result: Extract<JsonReadResult, { status: "valid" }> = {
    status: "valid",
    value,
    bytes: snapshot.bytes,
    mode: snapshot.mode,
  };
  // Keep the public read shape stable for existing callers/tests while
  // carrying inode authority into the conditional writer.
  Object.defineProperty(result, "identity", {
    configurable: false,
    enumerable: false,
    value: snapshot.identity,
    writable: false,
  });
  return result;
}

function backupTimestamp(now: Date): string {
  return now.toISOString().replaceAll("-", "").replaceAll(":", "").replace(".", "");
}

interface BackupIdentity {
  dev: number;
  ino: number;
}

function backupPathIsAuthoritative(
  path: string,
  identity: BackupIdentity | undefined,
  guard: JsonMutationGuard | undefined,
): boolean {
  if (identity === undefined || !mutationGuardUnchanged(guard)) return false;
  try {
    const metadata = lstatSync(path);
    return metadata.isFile()
      && !metadata.isSymbolicLink()
      && metadata.dev === identity.dev
      && metadata.ino === identity.ino
      && mutationGuardUnchanged(guard);
  } catch {
    return false;
  }
}

export function backupFile(
  path: string,
  now = new Date(),
  guard?: JsonMutationGuard,
): string {
  const backupPath = `${path}.backup-${backupTimestamp(now)}`;
  let sourceDescriptor: number | undefined;
  let descriptor: number | undefined;
  let backupCreated = false;
  let backupIdentity: BackupIdentity | undefined;
  try {
    requireMutationGuard(guard);
    sourceDescriptor = openSync(path, "r");
    const bytes = readFileSync(sourceDescriptor);
    const mode = fstatSync(sourceDescriptor).mode & 0o777;
    closeSync(sourceDescriptor);
    sourceDescriptor = undefined;
    requireMutationGuard(guard);
    descriptor = openSync(backupPath, "wx", 0o600);
    backupCreated = true;
    if (guard !== undefined) {
      const created = fstatSync(descriptor);
      backupIdentity = { dev: created.dev, ino: created.ino };
    }
    requireMutationGuard(guard);
    writeFileSync(descriptor, bytes);
    fchmodSync(descriptor, mode);
    fsyncSync(descriptor);
    closeSync(descriptor);
    descriptor = undefined;
    requireMutationGuard(guard);
    syncParentDirectory(backupPath);
    if (guard !== undefined && !backupPathIsAuthoritative(backupPath, backupIdentity, guard)) {
      throw new JsonMutationGuardChangedError();
    }
    return backupPath;
  } catch {
    if (sourceDescriptor !== undefined) {
      try {
        closeSync(sourceDescriptor);
      } catch {
        // Preserve secret-free backup failure.
      }
    }
    if (descriptor !== undefined) {
      try {
        closeSync(descriptor);
      } catch {
        // Preserve secret-free backup failure.
      }
    }
    let recoveryPath: string | undefined;
    const cleanupAllowed = guard === undefined
      || backupPathIsAuthoritative(backupPath, backupIdentity, guard);
    if (backupCreated && cleanupAllowed) {
      try {
        requireMutationGuard(guard);
        rmSync(backupPath, { force: true });
        requireMutationGuard(guard);
        syncParentDirectory(backupPath);
      } catch {
        const authoritative = guard === undefined
          ? pathExists(backupPath)
          : backupPathIsAuthoritative(backupPath, backupIdentity, guard);
        if (authoritative) {
          recoveryPath = backupPath;
        }
      }
    }
    throw new BackupFileError(recoveryPath);
  }
}

export class BackupFileError extends Error {
  constructor(readonly recoveryPath?: string) {
    super("Unable to back up JSON config");
    this.name = "BackupFileError";
  }
}

export class AtomicJsonWriteError extends Error {
  constructor(readonly committed: boolean) {
    super(committed
      ? "JSON config was replaced but directory durability is unconfirmed"
      : "Unable to write JSON config");
    this.name = "AtomicJsonWriteError";
  }
}

export function atomicWriteJson(
  path: string,
  value: Record<string, unknown>,
  prior: { mode?: number } = {},
): void {
  let encoded: string;
  try {
    const serialized = JSON.stringify(value, null, 2);
    if (serialized === undefined) throw new Error("not serializable");
    encoded = `${serialized}\n`;
  } catch {
    throw new AtomicJsonWriteError(false);
  }

  const temporaryPath = join(
    dirname(path),
    `.${basename(path)}.tmp-${process.pid}-${randomBytes(8).toString("hex")}`,
  );
  let descriptor: number | undefined;
  let renamed = false;
  try {
    descriptor = openSync(temporaryPath, "wx", 0o600);
    writeFileSync(descriptor, encoded, "utf8");
    if (prior.mode !== undefined) fchmodSync(descriptor, prior.mode);
    fsyncSync(descriptor);
    closeSync(descriptor);
    descriptor = undefined;
    renameSync(temporaryPath, path);
    renamed = true;
    syncParentDirectory(path);
  } catch {
    throw new AtomicJsonWriteError(renamed);
  } finally {
    if (descriptor !== undefined) {
      try {
        closeSync(descriptor);
      } catch {
        // Preserve the operation's secret-free error.
      }
    }
    if (!renamed) {
      try {
        rmSync(temporaryPath, { force: true });
      } catch {
        // Preserve the operation's secret-free error.
      }
    }
  }
}

export type ConditionalJsonWriteResult = ConditionalBytesWriteResult;

/** Apply a JSONC path edit against its original snapshot. No-op edits also succeed as `written`. */
export async function editJsoncPathAtomic(
  filePath: string,
  jsonPath: readonly (string | number)[],
  value: unknown,
  options: { mutationGuard?: JsonMutationGuard } = {},
): Promise<ConditionalBytesWriteResult> {
  return editJsoncPathAtomicSync(filePath, jsonPath, value, options);
}

export function editJsoncPathAtomicSync(
  filePath: string,
  jsonPath: readonly (string | number)[],
  value: unknown,
  options: JsoncEditOptions = {},
): ConditionalBytesWriteResult {
  return editJsoncPathsAtomicSync(filePath, [{ path: jsonPath, value }], options);
}

interface JsoncEditOptions {
  mutationGuard?: JsonMutationGuard;
  prior?: BytesReadResult;
  backup?: boolean;
}

export interface JsoncPathEdit {
  path: readonly (string | number)[];
  value: unknown;
  insert?: boolean;
}

/** Publish related edits together or leave the original snapshot in place. */
export function editJsoncPathsAtomicSync(
  filePath: string,
  edits: readonly JsoncPathEdit[],
  { mutationGuard, prior, backup }: JsoncEditOptions = {},
): ConditionalBytesWriteResult {
  const path = resolve(filePath);
  let snapshot: ReturnType<typeof readConfigBytes>;
  for (;;) {
    if (!mutationGuardUnchanged(mutationGuard)) return { status: "recovery-required" };
    const recovery = recoverFileTransaction(path, mutationGuard, { preserveUndisplacedPrepare: true });
    if (recovery.status === "manual") return { ...recovery, status: "recovery-required" };
    if (recovery.status === "recovered") continue;
    snapshot = readConfigBytes(path);
    // Another writer can displace the file between recovery and the read.
    if (snapshot.status !== "missing" || inspectJsonTransaction(path).status === "clear") break;
  }
  if (!mutationGuardUnchanged(mutationGuard)) return { status: "recovery-required" };
  if (prior !== undefined && (prior.status !== snapshot.status
    || (prior.status === "valid" && snapshot.status === "valid"
      && (!prior.bytes.equals(snapshot.bytes) || prior.mode !== snapshot.mode
        || prior.identity?.dev !== snapshot.identity?.dev || prior.identity?.ino !== snapshot.identity?.ino)))) {
    return { status: "changed" };
  }
  if (snapshot.status === "invalid") throw new Error(snapshot.error);

  const original = snapshot.status === "valid" ? snapshot.bytes.toString("utf8") : "{}\n";
  if (snapshot.status === "valid" && !snapshot.bytes.equals(Buffer.from(original, "utf8"))) {
    throw new Error("JSON config is not valid UTF-8");
  }
  const bom = original.startsWith("\uFEFF") ? "\uFEFF" : "";
  let text = original.slice(bom.length);
  const parser = loadJsoncParser();
  for (const edit of edits) text = applyJsoncPathEdit(text, edit, parser);
  if (snapshot.status === "valid" && bom + text === original) return { status: "written" };
  if (backup && snapshot.status === "valid") backupFile(path, undefined, mutationGuard);
  return writeConfigBytesIfUnchanged(path, Buffer.from(bom + text, "utf8"), snapshot, mutationGuard);
}

function applyJsoncPathEdit(
  text: string,
  { path: jsonPath, value, insert }: JsoncPathEdit,
  { modify, applyEdits, format, parse, parseTree, findNodeAtLocation, findNodeAtOffset, createScanner, SyntaxKind }: typeof import("jsonc-parser"),
): string {
  const errors: NonNullable<Parameters<typeof parse>[1]> = [];
  const root = parseTree(text, errors, JSONC_OPTIONS);
  if (errors.length > 0 || root?.type !== "object") throw new Error("JSON config is invalid");

  const segments = [...jsonPath];
  // A JSONC read and a path edit can select different values of a duplicate key.
  for (const [index, segment] of segments.entries()) {
    if (typeof segment !== "string") continue;
    const parent = findNodeAtLocation(root, segments.slice(0, index));
    if (parent?.type === "object"
      && (parent.children ?? []).filter((property) => property.children?.[0]?.value === segment).length > 1) {
      throw new Error("JSON config has a duplicate key at the edit path");
    }
  }
  const indentation = /^[\t ]+(?="[^\r\n]*"\s*:)/m.exec(text)?.[0] ?? "  ";
  const formattingOptions = {
    eol: /\r\n|\n/.exec(text)?.[0] ?? "\n",
    insertSpaces: !indentation.includes("\t"),
    tabSize: indentation.includes("\t") ? 1 : indentation.length,
  };

  let edits: ReturnType<typeof modify> | undefined;
  if (value === undefined && segments.length > 0) {
    const node = findNodeAtLocation(root, segments);
    if (node === undefined) return text;
    const parent = findNodeAtLocation(root, segments.slice(0, -1));
    const siblings = parent?.children ?? [];
    const scanner = createScanner(text, true);
    const sibling = parent?.type === "object" ? node.parent : node;
    if (sibling && siblings.length === 1) {
      // Removing the only item must remove its trailing comma as well.
      scanner.setPosition(node.offset + node.length);
      const hasComma = scanner.scan() === SyntaxKind.CommaToken;
      if (parent?.type === "array") {
        edits = [{ offset: node.offset, length: node.length, content: "" }];
        if (hasComma) edits.push({ offset: scanner.getTokenOffset(), length: 1, content: "" });
      } else if (hasComma) {
        text = applyEdits(text, [{ offset: scanner.getTokenOffset(), length: 1, content: "" }]);
      }
    } else if (sibling && siblings.length > 1) {
      // A comment can sit between the separator and the neighboring item.
      const last = siblings.at(-1) === sibling;
      const beforeComma = last ? siblings[siblings.length - 2] : sibling;
      scanner.setPosition(beforeComma.offset + beforeComma.length);
      if (scanner.scan() !== SyntaxKind.CommaToken) throw new Error("Unable to write JSON config");
      edits = [
        { offset: scanner.getTokenOffset(), length: scanner.getTokenLength(), content: "" },
        { offset: sibling.offset, length: sibling.length, content: "" },
      ];
    }
  }

  let edited: string;
  try {
    const pathEdits = edits ?? modify(text, segments, value, {
      isArrayInsertion: insert,
      getInsertionIndex: insert ? () => 0 : undefined,
    });
    edited = applyEdits(text, pathEdits);
    const [edit] = pathEdits;
    if (value !== undefined && edit !== undefined) {
      const container = edit.length === 0 ? findNodeAtOffset(root, edit.offset) : undefined;
      const multiline = container !== undefined
        && text.slice(container.offset, container.offset + container.length).includes("\n");
      if (edit.length > 0 || multiline) {
        const end = edit.offset + edit.content.length;
        const formatting = format(edited, { offset: edit.offset, length: edit.content.length }, formattingOptions);
        // The formatter can expand its range to the surrounding line.
        edited = applyEdits(edited, formatting.filter(({ offset, length }) => offset >= edit.offset && offset + length <= end));
      }
    }
    if (!isObject(parse(edited, errors, JSONC_OPTIONS)) || errors.length > 0) {
      throw new Error("Invalid edit");
    }
  } catch {
    throw new Error("Unable to write JSON config");
  }
  return edited;
}

export type JsonTransactionRecoveryResult = FileTransactionRecoveryResult;

export type JsonTransactionInspectionResult = FileTransactionInspectionResult;

/** Report unfinished transactions without changing the target or artifacts. */
export function inspectJsonTransaction(path: string): JsonTransactionInspectionResult {
  return inspectFileTransaction(path);
}

/** Recover an interrupted mutation before anybody interprets an absent config. */
export function recoverJsonTransaction(
  path: string,
  guard?: JsonMutationGuard,
): JsonTransactionRecoveryResult {
  return recoverFileTransaction(path, guard);
}

/**
 * Installs JSON only while the destination still matches the supplied read.
 * Existing destinations are displaced before comparison so a late writer is
 * preserved instead of being overwritten by a stale merge. Node 18 has no
 * portable no-replace rename or pathname compare-and-swap. A private, fsynced
 * phase journal makes interrupted displacement recoverable on the next run.
 * Successful replacements retain the displaced inode as a reported live
 * recovery so a writer with an already-open descriptor cannot lose data.
 * Hard-link failure never falls back to an overwriting rename.
 *
 * A successful or refused-but-displaced write also prunes this target's own
 * superseded committed transaction directories. `hook.ts`'s
 * bashrc route has always done this at both its settle and publish call
 * sites; this JSON engine's only production consumers (Claude Desktop/Code
 * adapters, via `claude-desktop.ts`/`claude-code.ts`) call straight into
 * this function and never prune themselves, so every crashed-prepare
 * leftover this route ever settles was retained forever — the bounded-growth
 * property the engine's own doc comments promise held only on the bashrc
 * route. Pruning here, once, closes it for every JSON consumer without
 * touching any of them.
 */
export function atomicWriteJsonIfUnchanged(
  path: string,
  value: Record<string, unknown>,
  prior: JsonReadResult,
  guard?: JsonMutationGuard,
): ConditionalJsonWriteResult {
  if (prior.status === "invalid") throw new Error("Unable to write JSON config");

  let encoded: Buffer;
  try {
    const serialized = JSON.stringify(value, null, 2);
    if (serialized === undefined) throw new Error("not serializable");
    encoded = Buffer.from(`${serialized}\n`, "utf8");
  } catch {
    throw new Error("Unable to write JSON config");
  }

  const snapshot: BytesReadResult = prior.status === "valid"
    ? { status: "valid", bytes: prior.bytes, mode: prior.mode, identity: prior.identity }
    : { status: "missing" };
  return writeConfigBytesIfUnchanged(path, encoded, snapshot, guard);
}

function writeConfigBytesIfUnchanged(
  path: string,
  encoded: Buffer,
  snapshot: BytesReadResult,
  guard: JsonMutationGuard | undefined,
): ConditionalJsonWriteResult {
  let result: ConditionalJsonWriteResult;
  try {
    result = atomicWriteBytesIfUnchanged(path, encoded, snapshot, guard);
  } catch {
    throw new Error("Unable to write JSON config");
  }
  if ((result.status === "written" || result.status === "changed") && result.recoveryPath !== undefined) {
    pruneSupersededTransactions(path, dirname(result.recoveryPath));
  }
  return result;
}
