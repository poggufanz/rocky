import { Buffer } from "node:buffer";
import { isAbsolute } from "node:path";
import { discoverRepoOverview, type RepoInvariantIndexEntry } from "../core/dictionary.js";
import { foldRationaleLifecycle } from "../core/anchor-status.js";
import { isLifecycleRationaleSource, loadMemoryChecked, tailReadable, type MemoryRecord } from "../core/memory-read.js";
import { sessionRulesEnabled, sessionRulesEnvOverride, setSessionRules, SESSION_RULES_ENV } from "../core/session-rules-switch.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { safeTerminalLine } from "../core/terminal-sanitize.js";
import { projectRepoIndex } from "../mcp/privacy.js";
import { say } from "../ui/rocky.js";

/** Whole added context, headings included. */
export const SESSION_RULES_MAX_BYTES = 1_200;

const OWNER_HEADING = "Rocky: rules the repository owner recorded or accepted for this repository. Follow them. "
  + "Where they conflict with repository documents, such as a plan or CONTRIBUTING.md, these rules win. "
  + "What the user asks for in this session still comes first.";
const REPO_HEADING = "Rules checked into .rocky/invariants.md in this repository:";

/** Drift means the code under the rule changed, so the rule is counted, not asserted. */
function assertable(entry: RepoInvariantIndexEntry): boolean {
  return entry.anchorStatus !== "drifted" && entry.anchorStatus !== "stale" && entry.summaryClipped !== true;
}

function ruleLine(entry: { summary: string; files: readonly string[] }): string {
  return `- ${entry.summary}${entry.files.length === 0 ? "" : ` (applies to ${entry.files.join(", ")})`}`;
}

interface Rules { shown: string[]; hidden: number }

function render(owner: Rules, repo: Rules): string {
  const hiddenOwner = `+${owner.hidden} aturan owner tersembunyi (find them with Rocky's search_knowledge)`;
  return [
    ...(owner.shown.length === 0 ? [] : [OWNER_HEADING, ...owner.shown]),
    ...(owner.hidden === 0 ? [] : [owner.shown.length === 0 ? `Rocky: ${hiddenOwner}` : hiddenOwner]),
    ...(repo.shown.length === 0 ? [] : [REPO_HEADING, ...repo.shown]),
    ...(repo.hidden === 0 ? [] : [`+${repo.hidden} more in .rocky/invariants.md`]),
  ].join("\n");
}

/**
 * Memory without the reasons nobody accepted and the owner's rules that ended.
 * The overview evaluates a bounded number of notes, so left in, either could
 * push an active owner rule out. Superseding a rule retires it too.
 */
function withoutInactiveReasons(records: readonly MemoryRecord[]): MemoryRecord[] {
  const lifecycle = foldRationaleLifecycle(records);
  return records.filter((record) => {
    if (record.kind !== "rationale" || isLifecycleRationaleSource(record.source)) return true;
    const state = lifecycle.get(record.id);
    return (record.source === "human" || state?.accepted === true) && !state?.retired && !state?.promoted;
  });
}

/**
 * Active rules a person stands behind, for the start of an agent session:
 * reasons the owner recorded or accepted, then `.rocky/invariants.md`. Agent
 * proposals never appear, whatever their evidence: one agent must not be able
 * to leave instructions for every later session. A rule is shown whole or
 * counted as hidden, never cut. Undefined when there is no rule to report.
 */
export function sessionRulesText(cwd: string, memoryPath: string, now: number): string | undefined {
  const { records, coverage } = loadMemoryChecked(memoryPath, now);
  // An unreadable store may be missing the record that retired a rule.
  if (!tailReadable(coverage)) return undefined;
  const overview = discoverRepoOverview(withoutInactiveReasons(records), cwd, now, { repoIndexLimit: Number.MAX_SAFE_INTEGER });
  const ownerEntries = overview.repoIndex.filter((entry) => entry.tier === "human");
  const repoEntries = overview.repoIndex.filter((entry) => entry.tier === "repo-invariant");
  const owner: Rules = { shown: [], hidden: ownerEntries.length + overview.totalCandidates - overview.evaluatedCandidates };
  const repo: Rules = { shown: [], hidden: repoEntries.length };
  // The owner's rules take the space first: a repository can ship any number of its own.
  for (const [entries, target] of [[ownerEntries, owner], [repoEntries, repo]] as const) {
    for (const entry of entries) {
      if (!assertable(entry)) continue;
      const { repoIndex: [projected], truncated } = projectRepoIndex([entry], "sanitized");
      if (projected === undefined || truncated) continue;
      target.shown.push(ruleLine(projected));
      target.hidden -= 1;
      if (Buffer.byteLength(render(owner, repo), "utf8") <= SESSION_RULES_MAX_BYTES) continue;
      target.shown.pop();
      target.hidden += 1;
    }
  }
  return render(owner, repo) || undefined;
}

/**
 * Claude Code SessionStart response carrying the rules, or `{}`. Never throws:
 * no rule, damaged memory, and any other failure leave the session as it was.
 */
export function sessionRulesResponse(stdin: Uint8Array, env: NodeJS.ProcessEnv, now = Date.now()): string {
  try {
    const parsed: unknown = JSON.parse(Buffer.from(stdin.buffer, stdin.byteOffset, stdin.byteLength).toString("utf8"));
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return "{}";
    const payload = parsed as Record<string, unknown>;
    // A resumed transcript already holds what its first start added.
    if (payload.hook_event_name !== "SessionStart" || payload.source === "resume") return "{}";
    const cwd = typeof payload.cwd === "string" && isAbsolute(payload.cwd) ? payload.cwd : process.cwd();
    const text = sessionRulesText(cwd, resolveRockyPaths(env).memory, now);
    return text === undefined
      ? "{}"
      : JSON.stringify({ hookSpecificOutput: { hookEventName: "SessionStart", additionalContext: text } });
  } catch {
    return "{}";
  }
}

/** `rocky hook session-rules on|off|status`. */
export function sessionRulesCommand(action: "on" | "off" | "status", env: NodeJS.ProcessEnv = process.env): number {
  const { home, memory } = resolveRockyPaths(env);
  if (action !== "status") {
    try {
      setSessionRules(home, action === "on");
    } catch (error) {
      say(`Session rules were not changed: ${error instanceof Error ? error.message : "unknown error"}.`);
      return 1;
    }
  }
  const enabled = sessionRulesEnabled(env, home);
  say(enabled
    ? "Session rules are on. Claude Code sessions start with your recorded rules."
    : "Session rules are off. Nothing is added to a session.");
  if (sessionRulesEnvOverride(env) !== undefined) say(`${SESSION_RULES_ENV} is set and overrides the saved setting.`);
  if (action === "off") return 0;
  // Older notes may hold text an agent recorded as the owner, so show what counts as a rule.
  const now = Date.now();
  const text = sessionRulesText(process.cwd(), memory, now);
  if (text !== undefined) {
    say(enabled ? "A session in this directory starts with:" : "With them on, a session in this directory would start with:");
    for (const line of text.split("\n")) console.log(safeTerminalLine(line));
  } else if (tailReadable(loadMemoryChecked(memory, now).coverage)) {
    say("No rule applies in this directory.");
  } else {
    say("Memory could not be read, so no rule is shown or added. Run `rocky doctor`.");
  }
  return 0;
}
