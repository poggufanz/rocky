import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { evaluateRationaleStanding, foldRationaleLifecycle, readSafePrefix, type CachedFileRead } from "../core/anchor-status.js";
import { AGENT_SESSION_ENV, agentStampFromEnv, personPresent, sanitizeSessionId } from "../core/agent-session.js";
import { runGit } from "../core/exec.js";
import {
  findGitRootInProcess,
  matchesGlob,
  MAX_INVARIANTS_BYTES,
  parseInvariants,
  repoRelativePath,
  upsertInvariantMarkdown,
} from "../core/invariants.js";
import { recordRationale } from "../core/memory.js";
import { isLifecycleRationaleSource, loadMemoryChecked, SAFE_ID_PATTERN, type MemoryRecord, type RationaleRecord } from "../core/memory-read.js";
import { safeTerminalLine } from "../core/terminal-sanitize.js";
import {
  atomicWriteBytesIfUnchanged,
  inspectFileTransaction,
  pruneSupersededTransactions,
  type BytesReadResult,
} from "../setup/file-transaction.js";
import { createTtyPromptPort, type PromptPort } from "../setup/prompt.js";
import { CliUsageError, parseNoArgs, reportCliUsage } from "./cli-args.js";
import { block, detail, prompt as rockyPrompt, say } from "../ui/rocky.js";

const GIT_TIMEOUT_MS = 10_000;
const GIT_MAX_OUTPUT_BYTES = 4 * 1024 * 1024;
const PROMOTE_USAGE = "rocky invariants --promote <id> [--yes]";
const INVARIANTS_REL = ".rocky/invariants.md";

export interface InvariantsDeps {
  /** Confirmation port; undefined means no terminal can answer. */
  prompt?: () => PromptPort | undefined;
  now?: number;
  /** False when no person is at a terminal. The CLI always sets it; in-process callers are trusted. */
  interactive?: boolean;
}

export async function invariantsCommand(
  argv: readonly string[] = [],
  cwd = process.cwd(),
  deps: InvariantsDeps = {},
): Promise<number> {
  let promote: { id: string; yes: boolean } | undefined;
  try {
    if (argv[0] === "--promote") promote = parsePromoteArgs(argv.slice(1));
    else parseNoArgs(argv, "rocky invariants");
  } catch (error) {
    const code = reportCliUsage(error, say, detail);
    if (code !== undefined) return code;
    throw error;
  }
  if (promote !== undefined) return promoteCommand(promote.id, promote.yes, cwd, deps);
  return listInvariants(cwd);
}

function parsePromoteArgs(args: readonly string[]): { id: string; yes: boolean } {
  const id = args[0];
  if (id === undefined || id.startsWith("--")) throw new CliUsageError("missing reason id", PROMOTE_USAGE);
  if (!SAFE_ID_PATTERN.test(id)) throw new CliUsageError("invalid reason id", PROMOTE_USAGE);
  const rest = args.slice(1);
  const unexpected = rest.find((arg, index) => index > 0 || arg !== "--yes");
  if (unexpected !== undefined) throw new CliUsageError(`unexpected argument: ${unexpected}`, PROMOTE_USAGE);
  return { id, yes: rest.length === 1 };
}

type InvariantsReadOutcome =
  | { status: "ok"; text: string }
  | { status: "missing" }
  | { status: "rejected"; reason: string };

function readInvariantsForListing(realRoot: string): InvariantsReadOutcome {
  try {
    const rockyStat = lstatSync(join(realRoot, ".rocky"));
    if (!rockyStat.isDirectory() || rockyStat.isSymbolicLink()) {
      return { status: "rejected", reason: `Refusing to read ${INVARIANTS_REL}: .rocky is not a plain directory.` };
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { status: "missing" };
    return { status: "rejected", reason: `Refusing to read ${INVARIANTS_REL}: could not inspect .rocky.` };
  }

  const read = readSafePrefix(realRoot, INVARIANTS_REL, MAX_INVARIANTS_BYTES, false);
  if (read !== undefined && read.complete) {
    return { status: "ok", text: read.bytes.toString("utf8") };
  }

  try {
    const fileStat = lstatSync(join(realRoot, ".rocky", "invariants.md"));
    if (fileStat.isFile() && !fileStat.isSymbolicLink() && fileStat.size > MAX_INVARIANTS_BYTES) {
      return {
        status: "rejected",
        reason: `Refusing to read ${INVARIANTS_REL}: file exceeds the ${MAX_INVARIANTS_BYTES}-byte limit.`,
      };
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { status: "missing" };
  }
  return { status: "rejected", reason: `Refusing to read ${INVARIANTS_REL}: it must be a plain file inside the repository.` };
}

async function listInvariants(cwd: string): Promise<number> {
  const top = await runGit(["-C", cwd, "rev-parse", "--show-toplevel"], undefined, { timeoutMs: GIT_TIMEOUT_MS });
  if (top.code !== 0) {
    say("No git repository here. Invariants live in the repository root.");
    return 1;
  }
  const root = top.stdout.trim();
  let realRoot: string;
  try {
    realRoot = realpathSync(root);
  } catch {
    say(`Could not resolve repository root to read ${INVARIANTS_REL}.`);
    return 1;
  }
  const loaded = readInvariantsForListing(realRoot);
  if (loaded.status === "missing") {
    say("No invariant file yet. Create .rocky/invariants.md to declare what each invariant guards.");
    return 0;
  }
  if (loaded.status === "rejected") {
    say(loaded.reason);
    return 1;
  }
  const { notes, errors } = parseInvariants(loaded.text);
  const filesResult = await runGit(["-C", root, "ls-files"], undefined, { timeoutMs: GIT_TIMEOUT_MS, maxOutputBytes: GIT_MAX_OUTPUT_BYTES });
  const files = filesResult.code === 0 ? filesResult.stdout.split("\n").filter((line) => line.length > 0) : [];
  say(`Parsed ${notes.length} invariant${notes.length === 1 ? "" : "s"} from .rocky/invariants.md.`);
  for (const note of notes) {
    console.log(`invariant: ${safeTerminalLine(note.invariant)}`);
    console.log(`  guarded by: ${note.guardedBy.map(safeTerminalLine).join(", ")}`);
    if (note.why !== undefined) console.log(`  why: ${safeTerminalLine(note.why)}`);
    for (const pattern of note.guardedBy) {
      if (files.length > 0 && !files.some((file) => matchesGlob(pattern, file))) {
        say(`Glob "${pattern}" matches no tracked file. Possible typo.`);
      }
    }
  }
  for (const error of errors) detail(`  skipped block: ${error}`);
  return 0;
}

/** Fails closed like `why --retire`: any agent session, even a malformed one, is not a human. */
function agentSession(env: NodeJS.ProcessEnv): boolean {
  return agentStampFromEnv(env) !== undefined || sanitizeSessionId(env[AGENT_SESSION_ENV]) !== undefined;
}

/** Why `record` cannot be promoted, or undefined when it can. */
function promoteRefusal(record: RationaleRecord, records: readonly MemoryRecord[], cwd: string): string | undefined {
  if (isLifecycleRationaleSource(record.source)) return `Record ${record.id} is a status change, not a reason.`;
  const life = foldRationaleLifecycle(records).get(record.id);
  if (life?.promoted === true) return `Reason ${record.id} is already promoted.`;
  if (life?.supersededBy !== undefined) return `Reason ${record.id} is superseded by ${life.supersededBy}.`;
  if (life?.retired === true) return `Reason ${record.id} is retired.`;
  if (record.files === undefined || record.files.length === 0) {
    return `Reason ${record.id} names no files, so the invariant would guard nothing.`;
  }
  const standing = evaluateRationaleStanding(record, new Map(), record.cwd || cwd, new Map<string, CachedFileRead>());
  if (standing.status === "stale") {
    return `Reason ${record.id} is stale: its cited code changed. Re-verify or replace it before promoting.`;
  }
  return undefined;
}

/** The current file as `atomicWriteBytesIfUnchanged` expects it; undefined when it is not a plain file. */
function readPrior(path: string): BytesReadResult | undefined {
  try {
    const metadata = lstatSync(path);
    if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.nlink > 1) return undefined;
    return { status: "valid", bytes: readFileSync(path), mode: metadata.mode & 0o777, identity: { dev: metadata.dev, ino: metadata.ino } };
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT" ? { status: "missing" } : undefined;
  }
}

async function confirmed(yes: boolean, deps: InvariantsDeps): Promise<boolean | undefined> {
  if (yes) return true;
  const port = (deps.prompt ?? createTtyPromptPort)();
  if (port === undefined) return undefined;
  return port.confirm(rockyPrompt("Write this invariant to .rocky/invariants.md?").trimEnd());
}

/**
 * One-way promotion of a local reason into the repository's
 * `.rocky/invariants.md`. The tombstone is appended only after the file write
 * lands, so a failed write leaves memory untouched; once it exists, the local
 * reason stays hidden even if the block is later deleted from the file.
 */
async function promoteCommand(id: string, yes: boolean, cwd: string, deps: InvariantsDeps): Promise<number> {
  if (agentSession(process.env)) {
    say("Only a human can promote a recorded reason.");
    return 1;
  }
  if (!personPresent(deps.interactive ?? true, process.env)) {
    say("Only a human can promote a recorded reason. Run this in a terminal.");
    return 1;
  }
  const root = findGitRootInProcess(cwd);
  if (root === undefined) {
    say("No git repository here. Invariants live in the repository root.");
    return 1;
  }
  const loaded = loadMemoryChecked();
  // Lifecycle events for a reason are appended after it, so a reason inside a
  // partial read still has every event about it inside that read.
  const record = loaded.records.find((r): r is RationaleRecord => r.kind === "rationale" && r.id === id);
  if (record === undefined) {
    say(`No recorded reason found with id ${id}.`);
    if (!loaded.complete) detail("Memory coverage is incomplete; the reason may lie outside the part read.");
    return 1;
  }
  const refusal = promoteRefusal(record, loaded.records, cwd);
  if (refusal !== undefined) {
    say(refusal);
    return 1;
  }
  const files = record.files!;
  const guardedBy = files.map((file) => repoRelativePath(root, record.cwd || cwd, file));
  if (guardedBy.some((path) => path === undefined)) {
    say(`Reason ${record.id} names a file outside this repository.`);
    return 1;
  }
  // A comma would split one guarded path into two globs when the block is read back.
  if (guardedBy.some((path) => path!.includes(","))) {
    say(`Reason ${record.id} names a file with a comma, which ${INVARIANTS_REL} cannot express.`);
    return 1;
  }

  const invariantsPath = join(root, ".rocky", "invariants.md");
  // An interrupted earlier write can leave the file displaced; reading it as
  // missing would rebuild the file from this one block and drop the rest.
  const pending = inspectFileTransaction(invariantsPath);
  if (pending.status === "pending") {
    say(`${INVARIANTS_REL} has an unfinished earlier write. Recover it first: ${pending.recoveryPath ?? invariantsPath}. Nothing was promoted.`);
    return 1;
  }
  const prior = readPrior(invariantsPath);
  if (prior === undefined) {
    say(`${INVARIANTS_REL} is not a plain file. Nothing was promoted.`);
    return 1;
  }
  const witness = [...new Set((record.citations ?? []).flatMap((citation) => citation.witnessTokens))];
  const invariantId = `inv-${createHash("sha256").update(`${files.join(",")}\n${record.excerpt}`).digest("hex").slice(0, 12)}`;
  const next = upsertInvariantMarkdown(prior.status === "valid" ? prior.bytes.toString("utf8") : "", {
    id: invariantId,
    invariant: record.excerpt,
    guardedBy: guardedBy as string[],
    ...(witness.length === 0 ? {} : { witness }),
    promotedFrom: record.id,
    since: new Date(deps.now ?? Date.now()).toISOString().slice(0, 10),
  });
  if (!roundTrips(next.block, invariantId, guardedBy as string[])) {
    say(`Reason ${record.id} cannot be written as a complete invariant block. Nothing was promoted.`);
    return 1;
  }
  const bytes = Buffer.from(next.text, "utf8");
  if (bytes.length > MAX_INVARIANTS_BYTES) {
    say(`${INVARIANTS_REL} would exceed ${MAX_INVARIANTS_BYTES} bytes and stop being read. Nothing was promoted.`);
    return 1;
  }

  say(`Promotion preview for ${INVARIANTS_REL}:`);
  block(next.block.split("\n"));
  const answer = await confirmed(yes, deps);
  if (answer === undefined) {
    say(`Promotion needs confirmation; pass --yes to write ${INVARIANTS_REL}.`);
    return 1;
  }
  if (!answer) {
    say("Nothing was promoted.");
    return 1;
  }

  const result = writeInvariants(invariantsPath, bytes, prior);
  if (result !== "written") {
    say(result);
    return 1;
  }
  try {
    recordRationale({
      cwd: root,
      agent: "human",
      rationale_fidelity: "raw",
      source: "promote",
      text: `Promoted ${record.id} to ${INVARIANTS_REL} (${invariantId})`,
      files,
      target: record.id,
      invariantHash: next.hash,
    });
  } catch {
    say(`Invariant ${invariantId} was written, but the promote record could not be saved to memory.`);
    return 1;
  }
  say(`Promoted reason ${record.id} to ${INVARIANTS_REL} as ${invariantId}. Commit the file to share it.`);
  return 0;
}

/**
 * The block reads back as exactly one note with a non-empty invariant and the
 * same id and guarded paths: the tombstone is one-way, so a block that would
 * lose any of them must never be written.
 */
function roundTrips(block: string, id: string, guardedBy: readonly string[]): boolean {
  const { notes, errors } = parseInvariants(block);
  if (errors.length > 0 || notes.length !== 1) return false;
  const note = notes[0];
  return note.id === id
    && note.invariant.length > 0
    && note.guardedBy.length === guardedBy.length
    && note.guardedBy.every((path, index) => path === guardedBy[index]);
}

/** "written", or the line explaining why nothing was written. */
function writeInvariants(path: string, bytes: Buffer, prior: BytesReadResult): string {
  try {
    const rockyDir = dirname(path);
    mkdirSync(rockyDir, { recursive: true });
    const dirStat = lstatSync(rockyDir);
    if (!dirStat.isDirectory() || dirStat.isSymbolicLink()) return `.rocky is not a plain directory. Nothing was promoted.`;
    const result = atomicWriteBytesIfUnchanged(path, bytes, prior);
    if (result.status === "written") {
      // `.rocky/` is committed with the repository: drop every committed
      // transaction, this one included, so `git add .rocky` stages only the
      // file. Pending transactions are never touched by the prune.
      pruneSupersededTransactions(path);
      return "written";
    }
    if (result.status === "changed" && result.recoveryPath !== undefined) {
      pruneSupersededTransactions(path, dirname(result.recoveryPath));
    }
    if (result.status === "changed") return `${INVARIANTS_REL} changed during promotion. Nothing was promoted; run the command again.`;
    return `${INVARIANTS_REL} needs recovery before promotion: ${result.recoveryPath ?? path}. Nothing was promoted.`;
  } catch {
    return `Could not write ${INVARIANTS_REL}. Nothing was promoted.`;
  }
}
