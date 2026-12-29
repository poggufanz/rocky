#!/usr/bin/env node
/**
 * rocky — a local CLI that remembers failed commands and what fixed them.
 *
 * Public surface:
 *   rocky run "<command>"     run a command; rocky remembers its failures and what followed
 *   rocky recall [--ai] <query> search the memory of past errors
 *   rocky attempts [<fingerprint|query>] [--all-dirs] [--limit 1..50] [--json]
 *   rocky attempts --card <card_id> --json [--limit 1..50]
 *                             show every attempt at a recurring error
 *   rocky                     open the desktop app where it is installed,
 *                             otherwise the browser view on Main
 *   rocky dash                open the browser view on Dash
 *   rocky hook|mcp|model|setup distribution bridge commands
 *   rocky watch|check|what|how|why|digest|quiz|export v0.3–v0.5 surfaces
 *   rocky --help [--all]      short grouped view; --all prints every flag and endpoint
 *   rocky --version
 */

// Only these load at startup. Every command module loads on dispatch, through
// `await import()` inside its `case`, so `rocky --version`, each shell-hook
// spawn and each agent-hook call do not parse the whole command graph first.
// cli-startup-boundary.test.ts walks the static import closure and keeps it so.
import { fileURLToPath } from "node:url";
import { CliUsageError, parseExactCommand, reportCliUsage } from "./commands/cli-args.js";
import { PACKAGE_NAME, PACKAGE_VERSION } from "./core/package-info.js";
import { ANTIGRAVITY_RESPONSES, isAntigravityHookEvent, type AntigravityHookEvent } from "./harnesses/antigravity-events.js";
import { isPluginHarness, type PluginHarnessId } from "./harnesses/plugin-harness.js";
import type { ListeningHookFields } from "./harnesses/types.js";
import type { HarnessId } from "./setup/harness-registry.js";
import { detail, flushHookSpeech, say } from "./ui/rocky.js";

/**
 * `rocky --help`: one screen, grouped by what you do. The
 * `version:` line stays because the release check reads it from this output;
 * the network facts stay because a short help must not hide what leaves the
 * machine. `HELP` below is the full reference, behind `rocky --help --all`.
 * documentation.test.ts holds the line and column budget of this text.
 */
const HELP_SHORT = `rocky — a local CLI that remembers failed commands and what fixed them.
version: ${PACKAGE_NAME}@${PACKAGE_VERSION}
usage: rocky <verb> [args]
  core    run | wrap | watch | recall | attempts | stats | dash
  review  check | brief | what | how | why | teach | search
  memory  digest | quiz | export | import | concepts | sessions |
          invariants | journal | repl
  setup   doctor | hook install|uninstall|status | setup | mcp | model | pack
There is no telemetry. A registry lookup (rocky check) sends package names
only, to registry.npmjs.org, and only with your consent. The GUI fetches its
model list from models.dev. GUI chat code questions go to your BYOK model.
every flag, every endpoint: rocky --help --all`;

const HELP = `
rocky — a local CLI that remembers failed commands and what fixed them.

install:
  npm install -g ${PACKAGE_NAME}
  version: ${PACKAGE_NAME}@${PACKAGE_VERSION}

usage:
  rocky run "<command>"     run a command through rocky. Failures are remembered;
                            when the same error returns, rocky shows what worked
                            after it last time. It does not claim what changed.
                            On Windows, cmd.exe runs the command.
  rocky wrap [--harness <name>] -- <cmd> [args...]
                            run an agent in an interactive Rocky Desk session.
                            The harness defaults to generic.
  rocky watch "<command>" [--quiet]
                            run a long command and wait for it. Failures are
                            remembered the same way as with run, the stderr tail
                            is saved on failure, and a desktop notification (or a
                            terminal bell) signals that it finished. --quiet
                            prints plain facts on stderr only and sends no
                            notification.
  rocky brief [--since <ref|24h>] [--quiet] [--ai] [--decompose]
                            summarize what changed since the last brief: commits
                            by area, remembered failures and fixes, touched
                            invariant guards, and questions a reviewer may ask.
                            --ai polishes the wording via loopback Ollama only.
                            --decompose appends a behavior, fields, and verify
                            checklist.
  rocky recall [--cwd <path>] [--exit <code>] [--since|--after <time>] [--before <time>] [--limit 1..50] [--json] [--] <query...>
                            search remembered failures. Matches words from the
                            error or the command.
  rocky recall --ai [--] <query...>
                            --ai asks the configured local Ollama after the
                            deterministic recall.
  rocky search [--kind failure|fix|triple|note|rationale|explain] [--cwd <path>] [--exit <code>] [--since|--after <time>] [--before <time>] [--limit 1..20] [--all] [--json] [--] <query...>
                            search across all remembered knowledge by keyword,
                            including file-scoped rationales, failures, fixes,
                            intents, notes, and explain records. --all also
                            shows hidden reasons.
  rocky attempts [<fingerprint|query>] [--all-dirs] [--limit 1..50] [--json]
                            show every attempt at a recurring error.
  rocky attempts --card <card_id> --json [--limit 1..50]
                            list entries across all ages joined to one change card.
  rocky what [--ai] [--] <query...>
                            look up what a remembered intent became.
  rocky how [--diff] [--] <query...>
                            show how a remembered intent became code.
  rocky why [--diff] [--all] [--] <file>
                            show why a remembered change touched the file.
                            --all also shows hidden reasons (stale, retired,
                            superseded).
  rocky why --add "<text>" [--files a.ts,b.ts]
                            record your own reason. --files names the files it
                            explains. Without --files, it attaches to the newest
                            failure or fix recorded in this directory.
  rocky why --retire <id> [--reason "<text>"]
  rocky why --accept <id>
  rocky why --supersede <old-id> <new-id>
                            change a recorded reason's status by appending a
                            new record. Refused inside an agent session.
  rocky why --propose "<claim>" --files a.ts[,b.ts] --quote '<path>:<text>'
                            [--quote ...] [--supersedes <id>]
                            propose a rule about cited code. Seven checks run
                            first; only pointers to the quoted code are kept.
  rocky why --proposals [--stale] [--limit <n>] [--json]
                            list unreviewed proposals and stale rules in this
                            repository (read-only).
  rocky teach <file>[:<line>] [--ladder]
                            explain why this code exists, from a witness record
                            or local evidence.
  rocky digest              show this week's pattern of remembered intent.
  rocky quiz                practice newest remembered intent or note; asks, then reveals,
                            deterministic newest-first, repeats unchanged candidates, and
                            never grades.
  rocky export [--kind failure|fix|note|triple] [--since ISO|Nd]
                            dump raw memory as JSONL on stdout. triple = intent.
  rocky import [<file>|-] [--apply] [--json]
                            validate, redact, and restore native Rocky JSONL
                            records from a file or stdin. Defaults to dry-run
                            unless --apply is given.
  rocky concepts            list the concepts in memory, with counts and aliases.
  rocky concept <id>        show the newest-first evidence for one concept.
  rocky concept alias [--retract] "<phrase>" <id>
                            add or retract one phrase -> concept alias.
  rocky model status        report the local-AI configuration without loading a model.
  rocky model use [--exposure sanitized|raw] <installed-model>
                            probe an installed Ollama model, then enable local AI.
  rocky model off           disable local AI in rocky. Ollama stays untouched.
  rocky pack add <id> [--from <dir>] [--json]
                            install the bundled syntax dictionary pack for one
                            language. Every file is verified against the bundled
                            lock before it replaces an installed pack. No network.
                            --from installs a local manifest.json and
                            concepts.json as unpinned dev data.
  rocky pack list [--json]  list installed syntax packs and versions.
  rocky pack remove <id> [--json]
                            remove one installed syntax pack and its files.
  rocky knowledge list --kind <rules|invariants|attempts|memory> --json
                            list rules, invariants, attempts, or memory items.
  rocky knowledge detail --kind <...> --id <id> --json
                            show full detail for one knowledge item.
  rocky config get --json   read public configuration without raw keys.
  rocky config set --stdin --json
                            apply a JSON config patch from stdin.
  rocky
                            open the desktop app where it is installed,
                            otherwise the browser view on Main.
  rocky dash                open the browser view on Dash.
                            The browser view is one link, one route, loopback
                            only, with a fresh token each launch. --no-open
                            prints the URL instead, --port=<n> picks the
                            port, and ctrl-c stops the server.
  rocky stats [--cycles | --attempts [--json]]
                            show what rocky holds in memory. --cycles lists the
                            top failure fingerprints with counts, local only.
                            --attempts reports the shown-versus-held note study. Outcome numbers stay hidden until it stops.
  rocky journal "<note>"    write one dogfood note as a single line. Local file only.
  rocky invariants          list remembered invariant notes from .rocky/invariants.md
                            and report globs that guard nothing.
  rocky invariants --promote <id> [--yes]
                            copy one live recorded reason into .rocky/invariants.md
                            after a preview and a [y/N] confirmation; --yes skips
                            the prompt. One-way: the local reason stays hidden.
  rocky sessions [--limit <n>]
                            list work sessions derived from memory: grouped by cwd,
                            split on a 30-minute gap. Derived at read time only,
                            newest-first.
  rocky sessions <index>    show one session's evidence in chronological order.
  rocky repl [--ai]         stay in one loop over recall/what/why/how/concepts/
                            sessions instead of paying startup per call.
                            --ai passes through to recall and what. Type help
                            inside for the command list, quit or exit to leave.
  rocky mcp                 serve read-only memory tools over stdio.
                            note_expectation write tool enabled by default.
  rocky doctor [--json] [--repo <path>]
                            run read-only diagnostics across host/MCP setup,
                            shell hooks, spool state, repo capture, and local
                            model configuration. Never writes files.
  rocky setup               configure detected MCP hosts with sanitized exposure.
  rocky setup --check       verify owned host registrations and the rocky MCP tools.
  rocky setup --remove      remove owned rocky registrations from detected hosts,
                            and move a managed voice skill that an older release
                            installed into a backup folder. Refuses while desk
                            consent is approved.
  rocky setup --replace     replace conflicting registrations after confirmation.
  rocky setup --harness     open a checkbox picker (Up/Down, Space, Enter) for hosts.
  rocky setup --harness <id> [--harness <id>] [--yes]
                            configure only the named hosts: claude-code, codex,
                            opencode, gemini-cli, copilot-cli, cursor, and antigravity offer MCP.
                            pi and omp install managed extensions. Pi offers MCP
                            when pi-mcp-adapter is configured.
  rocky setup --harness generic
                            print MCP and AGENTS.md instructions for manual setup.
  rocky setup --mcp-exposure sanitized|raw
                            choose the projected-memory exposure during configure.
  rocky setup --agent-hooks [--harness claude-code|codex]
                            install hooks after explicit consent. Without a harness,
                            setup offers Claude Code and any detected Codex profile.
                            Use --no-rationale-gate to omit the advisory Claude Code
                            PreToolUse hook. Add Codex notify manually if wanted.
  rocky setup --uninstall-agent-hooks [--harness claude-code|codex]
                            remove Rocky's agent hooks. Alias: --remove-agent-hooks.
                            Refuses while desk consent is approved.
  rocky setup --status [--harness claude-code|codex]
                            report host/MCP registration via rocky setup --check and
                            agent-hook state/capability; spool and Ollama/model health
                            are not checked. Alias: --agent-hooks-status.
  rocky setup --repo <path> --allow-capture|--revoke-capture|--check-capture|--purge-capture
                            listening consent for one git repo. The disk budget is
                            160 MiB per repo, with the oldest data pruned first.
                            check shows the disk held. purge revokes capture and
                            deletes history, with no undo.
  rocky check [--pre-push|--install-hook|--offline|--quiet]
                            run the hull check before a push.
  rocky check --prompt "<text>" [--stdin] [--quiet]
                            score prompt clarity locally, with no model. Always
                            exits 0.
  rocky check --decompose [--quiet]
                            split the staged change into behavior, fields, and
                            verify. Local only; always exits 0.
  rocky hook install        install the rocky shell hook for bash and PowerShell.
                            Every command's result is checked and failures are
                            remembered. The bash hook asks before dangerous
                            commands.
  rocky hook uninstall      remove the shell hook. Memory stays.
  rocky hook status         report whether the shell hook is installed.
  rocky hook agent-event claude-code|codex
                            private fail-open agent hook endpoint; stdout is always {}.
  rocky hook agent-event gemini-cli
                            captures local hook evidence and may return AfterTool context.
  rocky hook agent-event opencode|pi|omp
                            captures local shell outcomes and consented Listening metadata.
  rocky hook agent-event cursor [beforeSubmitPrompt]
                            captures local hook evidence and allows prompt submission.
  rocky hook agent-event copilot-cli|vscode [event]
                            captures local hook evidence. The event may come from argv.
  rocky hook agent-event antigravity PreToolUse|PostToolUse|Stop
                            ingest one Antigravity hook event from stdin
  rocky hook agent-event generic --rationale "<text>" [--files a.ts,b.ts]
                            any agent can record why here, in one line. No vendor
                            log needed.
  rocky hook listen-event <harnessId> --surface <cli|ide|local>
                            one-shot native event ingress; static argv, stdin
                            JSON only, fail-open, stdout stays empty.
                            OpenCode defaults to the cli surface.
  rocky hook gate-event claude-code
                            PreToolUse advisory endpoint; reads one hook payload from
                            stdin, prints {} or one advisory note, never blocks,
                            always exits 0.
  rocky hook session-start claude-code
                            private SessionStart endpoint; records the session id
                            for rocky run; prints {} unless session rules are on.
  rocky hook session-rules on|off|status
                            start Claude Code sessions with the rules you recorded
                            and .rocky/invariants.md; off by default.
  rocky hook tool-result claude-code
                            private Bash/PowerShell result endpoint; records unwrapped
                            agent failures and fixes; stdout is always {}.
  rocky hook note-expectation
                            private MCP endpoint that records an agent expectation.
  rocky hook propose-rule   private MCP endpoint for agent rule proposals; on by
                            default unless ROCKY_PROPOSE_RULE=off,
                            ~/.rocky/propose-rule-off, ROCKY_MCP_WRITE=off, or
                            ~/.rocky/mcp-write-off.

Memory lives in ~/.rocky/memory.jsonl. There is no telemetry. Outside calls:
rocky check asks registry.npmjs.org whether a package exists (package name only,
after you say yes first; offline never blocks), and the GUI model picker asks
models.dev for the model list. GUI Main chat code questions send the question,
carved excerpts, and memory evidence to the model you configure, only when you
set one; a memory-only question sends nothing. Configured hosts control what they
forward; optional AI uses loopback Ollama only.
ROCKY_VERBOSE=1 shows internal counters and record ids; default output hides them.
`;

type HelpView = "short" | "full";

/**
 * `rocky --help [--all]`. Only a leading `--all` asks for the full reference.
 * The token reported as unexpected is the first one that is not that leading
 * `--all`, so `--help --all junk` blames `junk` and never the `--all`.
 */
function parseHelpArgs(args: readonly string[]): HelpView {
  const full = args[0] === "--all";
  const unexpected = args[full ? 1 : 0];
  if (unexpected !== undefined) throw new CliUsageError(`unexpected argument: ${unexpected}`, "rocky --help [--all]");
  return full ? "full" : "short";
}

/** The short grouped view or the full reference, on stdout. */
function printHelp(view: HelpView): number {
  console.log(view === "full" ? HELP : HELP_SHORT);
  return 0;
}

type HookRequest =
  | { kind: "install" | "uninstall" | "status" }
  | { kind: "cursor-agent-event"; allowHook: boolean }
  | { kind: "copilot-agent-event"; harness: "copilot-cli" | "vscode"; event?: string; personal: boolean }
  | { kind: "antigravity-agent-event"; event: AntigravityHookEvent }
  | {
    kind: "agent-event";
    adapter: "claude-code" | "codex" | "gemini-cli" | PluginHarnessId | "generic";
    argvPayload?: string;
    rationale?: string;
    explainCode?: string;
    explainBusiness?: string;
    files?: string[];
  }
  | { kind: "gate-event"; vendor: string }
  | { kind: "listen-event"; harnessId: string; surface: string }
  | { kind: "session-start"; vendor: "claude-code" }
  | { kind: "session-rules"; action: "on" | "off" | "status" }
  | { kind: "tool-result"; vendor: "claude-code" }
  | { kind: "note-expectation" }
  | { kind: "propose-rule" };

interface NotifyFlags {
  rationale?: string;
  explainCode?: string;
  explainBusiness?: string;
  files?: string[];
  /** Everything left after `--rationale`/`--explain-*`/`--files` are consumed. */
  positionals: string[];
}

function isFlagToken(value: string | undefined): boolean {
  return typeof value === "string" && value.startsWith("--");
}

/**
 * Pull `--rationale <text>`, `--explain-code <text>`, `--explain-business <text>`
 * and `--files a,b` out of one `agent-event` invocation's trailing args, in
 * any order, leaving everything else as positionals (codex's optional payload).
 * A flag with a missing or flag-shaped value is dropped, not thrown — this
 * endpoint stays fail-open end to end, including at argument parsing.
 */
function parseNotifyFlags(args: readonly string[]): NotifyFlags {
  const positionals: string[] = [];
  let rationale: string | undefined;
  let explainCode: string | undefined;
  let explainBusiness: string | undefined;
  let files: string[] | undefined;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "--rationale") {
      const value = args[i + 1];
      if (typeof value === "string" && !isFlagToken(value)) {
        rationale = value;
        i += 1;
      }
      continue;
    }
    if (arg === "--explain-code") {
      const value = args[i + 1];
      if (typeof value === "string" && !isFlagToken(value)) {
        explainCode = value;
        i += 1;
      }
      continue;
    }
    if (arg === "--explain-business") {
      const value = args[i + 1];
      if (typeof value === "string" && !isFlagToken(value)) {
        explainBusiness = value;
        i += 1;
      }
      continue;
    }
    if (arg === "--files") {
      const value = args[i + 1];
      if (typeof value === "string" && !isFlagToken(value)) {
        const list = value.split(",").map((entry) => entry.trim()).filter((entry) => entry.length > 0);
        if (list.length > 0) files = list;
        i += 1;
      }
      continue;
    }
    positionals.push(arg);
  }
  return {
    ...(rationale === undefined ? {} : { rationale }),
    ...(explainCode === undefined ? {} : { explainCode }),
    ...(explainBusiness === undefined ? {} : { explainBusiness }),
    ...(files === undefined ? {} : { files }),
    positionals,
  };
}

function parseHookArgs(argv: readonly string[]): HookRequest {
  const [subcommand, ...rest] = argv;
  if (subcommand === "install" || subcommand === "uninstall" || subcommand === "status") {
    if (rest.length !== 0) {
      throw new CliUsageError(`unexpected argument: ${rest[0]}`, "rocky hook install|uninstall|status");
    }
    return { kind: subcommand };
  }
  if (subcommand === "agent-event") {
    const [adapter, ...flagArgs] = rest;
    if (adapter === "cursor" && (flagArgs.length === 0
      || (flagArgs.length === 1 && (flagArgs[0] === "beforeSubmitPrompt" || flagArgs[0] === "preToolUse")))) {
      return { kind: "cursor-agent-event", allowHook: flagArgs.length === 1 };
    }
    if ((adapter === "copilot-cli" || adapter === "vscode") && (flagArgs.length <= 1
      || (adapter === "copilot-cli" && flagArgs.length === 2 && flagArgs[1] === "--personal"))) {
      return { kind: "copilot-agent-event", harness: adapter, event: flagArgs[0], personal: flagArgs.length === 2 };
    }
    if (adapter === "antigravity" && flagArgs.length === 1 && isAntigravityHookEvent(flagArgs[0])) {
      return { kind: "antigravity-agent-event", event: flagArgs[0] };
    }
    if ((adapter === "gemini-cli" || isPluginHarness(adapter)) && flagArgs.length === 0) {
      return { kind: "agent-event", adapter };
    }
    if (adapter === "generic" || adapter === "claude-code") {
      const { rationale, explainCode, explainBusiness, files, positionals } = parseNotifyFlags(flagArgs);
      if (positionals.length === 0) {
        return {
          kind: "agent-event",
          adapter,
          ...(rationale === undefined ? {} : { rationale }),
          ...(explainCode === undefined ? {} : { explainCode }),
          ...(explainBusiness === undefined ? {} : { explainBusiness }),
          ...(files === undefined ? {} : { files }),
        };
      }
    }
    if (adapter === "codex") {
      const { rationale, explainCode, explainBusiness, files, positionals } = parseNotifyFlags(flagArgs);
      if (positionals.length === 0 || positionals.length === 1) {
        return {
          kind: "agent-event",
          adapter,
          ...(positionals.length === 1 ? { argvPayload: positionals[0] } : {}),
          ...(rationale === undefined ? {} : { rationale }),
          ...(explainCode === undefined ? {} : { explainCode }),
          ...(explainBusiness === undefined ? {} : { explainBusiness }),
          ...(files === undefined ? {} : { files }),
        };
      }
    }
  }
  if (subcommand === "listen-event") {
    const harnessId = rest[0];
    if (typeof harnessId === "string" && harnessId.length > 0
      && rest[1] === "--surface" && typeof rest[2] === "string" && rest[2].length > 0 && rest.length === 3) {
      return { kind: "listen-event", harnessId, surface: rest[2] };
    }
    if (isPluginHarness(harnessId) && rest.length === 1) return { kind: "listen-event", harnessId, surface: "cli" };
    throw new CliUsageError(
      "hook listen-event needs one harness id and one surface",
      "rocky hook listen-event <harnessId> --surface <cli|ide|local|profile>",
    );
  }
  if (subcommand === "gate-event") {
    const [vendor, ...extra] = rest;
    if (typeof vendor === "string" && vendor.length > 0 && extra.length === 0) {
      return { kind: "gate-event", vendor };
    }
  }
  if (subcommand === "session-start") {
    const [vendor, ...extra] = rest;
    if (vendor === "claude-code" && extra.length === 0) {
      return { kind: "session-start", vendor };
    }
  }
  if (subcommand === "session-rules") {
    const [action, ...extra] = rest;
    if ((action === "on" || action === "off" || action === "status") && extra.length === 0) {
      return { kind: "session-rules", action };
    }
  }
  if (subcommand === "tool-result") {
    const [vendor, ...extra] = rest;
    if (vendor === "claude-code" && extra.length === 0) {
      return { kind: "tool-result", vendor };
    }
  }
  if (subcommand === "note-expectation" && rest.length === 0) {
    return { kind: "note-expectation" };
  }
  if (subcommand === "propose-rule" && rest.length === 0) {
    return { kind: "propose-rule" };
  }
  throw new CliUsageError(
    "hook needs one known subcommand",
    "rocky hook install|uninstall|status|agent-event claude-code|codex|gemini-cli|opencode|pi|omp|cursor|copilot-cli|vscode|antigravity|generic|gate-event <vendor>|listen-event <harnessId> --surface <surface>|session-start claude-code|session-rules on|off|status|tool-result claude-code|note-expectation|propose-rule",
  );
}

const GATE_STDIN_CAP_BYTES = 2 * 1024 * 1024;

/**
 * Read all of stdin for `gate-event`, bounded. A truncated or unreadable
 * payload is not fatal here — `gateEvent` parses tolerant JSON and fails
 * open on anything it cannot understand, so this reader only needs to
 * avoid unbounded memory growth, not validate the payload.
 */
async function readGateEventStdin(): Promise<string> {
  const chunks: Buffer[] = [];
  let total = 0;
  try {
    for await (const chunk of process.stdin) {
      const buffer: Buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk as string);
      total += buffer.byteLength;
      if (total > GATE_STDIN_CAP_BYTES) break;
      chunks.push(buffer);
    }
  } catch {
    // A stdin stream error still must not throw out of the gate.
  }
  return Buffer.concat(chunks).toString("utf8");
}

interface HookStdinResult {
  bytes: Uint8Array;
  overflow: boolean;
  readError: boolean;
}

/** Bounded stdin read for one-shot hook lanes. Flags overflow or stream read errors without throwing. */
async function readHookStdin(maxBytes: number): Promise<HookStdinResult> {
  const chunks: Buffer[] = [];
  let total = 0;
  try {
    for await (const chunk of process.stdin) {
      const buffer: Buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk as string);
      if (total + buffer.byteLength > maxBytes) {
        return { bytes: Buffer.alloc(0), overflow: true, readError: false };
      }
      chunks.push(buffer);
      total += buffer.byteLength;
    }
  } catch {
    // A stdin stream error still must not throw out of the hook; surface it so callers can choose.
    return { bytes: Buffer.concat(chunks), overflow: false, readError: true };
  }
  return { bytes: Buffer.concat(chunks), overflow: false, readError: false };
}

/** Host-consent probe for the listen lane: explicit opt-in only, never PATH/config guessing. */
function listenHostConsent(harness: string): boolean {
  const raw = process.env.ROCKY_LISTEN_HOSTS ?? "";
  return raw.split(",").some((entry) => entry.trim() === harness);
}

function listeningRecorder(harness: HarnessId, byteLength: number, surface: "local" | "cli" = "local") {
  if (!listenHostConsent(harness)) return undefined;
  return async (fields: ListeningHookFields) => {
    try {
      const { LISTEN_INGRESS_MAX_BYTES } = await import("./harnesses/shared/field-extract.js");
      if (byteLength > LISTEN_INGRESS_MAX_BYTES) return;
      const { recordHookListeningEvent } = await import("./listening/hook-ingress.js");
      recordHookListeningEvent(harness, fields, surface, true);
    } catch {
      // Listening failures must not change the native hook's other work.
    }
  };
}

/** `rocky hook listen-event <harnessId> --surface <surface>`: static argv, stdin JSON, fail-open, empty stdout. */
async function runListenEvent(harnessId: string, surface: string): Promise<number> {
  const hostConsent = listenHostConsent(harnessId);
  try {
    const { LISTEN_INGRESS_MAX_BYTES } = await import("./harnesses/shared/field-extract.js");
    const stdinRead = await readHookStdin(LISTEN_INGRESS_MAX_BYTES);
    if (!hostConsent || stdinRead.overflow || stdinRead.readError) return 0;
    const { handleListenEvent } = await import("./commands/listen-event-hook.js");
    await handleListenEvent(["listen-event", harnessId, "--surface", surface], stdinRead.bytes, { hostConsent });
  } catch {
    // Fail open: host work never breaks on capture trouble. Stdout stays empty.
  }
  return 0;
}

/** `rocky hook gate-event <vendor>`: read stdin, decide, print, always exit 0. */
async function runGateEvent(vendor: string): Promise<number> {
  const stdin = await readGateEventStdin();
  let stdout = "{}"; // the hook's allow decision
  try {
    const { gateEvent } = await import("./agent/gate.js");
    stdout = gateEvent(vendor, stdin).stdout;
  } catch {
    // `gateEvent` never throws, but the module can fail to load. The gate must
    // never block work by breaking, so a load failure allows.
  }
  try {
    process.stdout.write(stdout);
  } catch {
    // Never fail the hook because stdout could not be written.
  }
  return 0;
}

interface JsonStdinHookSpec {
  fallback?: string;
  /** Load the hook module lazily and return its stdin byte cap and handler. */
  load: () => Promise<{
    maxBytes: number;
    handle: (bytes: Uint8Array) => string | Promise<string>;
  }>;
  /**
   * Required policy when stdin errors before EOF (no default):
   * - "drop": return "{}" without invoking `handle`
   * - "use-bytes": invoke `handle` with the bytes buffered before the error
   */
  onReadError: "drop" | "use-bytes";
}

/** Shared fail-open runner for JSON-stdout stdin hooks. */
async function runJsonStdinHook(spec: JsonStdinHookSpec): Promise<number> {
  // Broken stdout pipes can emit async errors (for example EPIPE) after write() returns.
  process.stdout.on("error", () => {});
  let stdout = spec.fallback ?? "{}";
  try {
    const { maxBytes, handle } = await spec.load();
    const stdinRead = await readHookStdin(maxBytes);
    const shouldDrop = stdinRead.overflow || (stdinRead.readError && spec.onReadError === "drop");
    if (!shouldDrop) {
      stdout = await handle(stdinRead.bytes);
    }
  } catch {
    // Module loading or awaiting can fail. Keep the hook's fail-open response.
  }
  try {
    process.stdout.write(stdout, () => {});
  } catch {
    // Ignore sync stdout write errors so the hook stays fail-open.
  }
  return 0;
}

/**
 * `rocky hook session-start claude-code`: read stdin, record session id, print {}, always exit 0.
 * With session rules on, the output carries the owner's rules instead of {}.
 */
function runSessionStart(): Promise<number> {
  return runJsonStdinHook({
    load: async () => {
      const { SESSION_START_STDIN_CAP_BYTES, sessionStartHook } = await import("./commands/session-start-hook.js");
      return {
        maxBytes: SESSION_START_STDIN_CAP_BYTES,
        handle: async (bytes) => {
          const recorded = sessionStartHook(bytes, process.env);
          const { sessionRulesEnabled } = await import("./core/session-rules-switch.js");
          const { resolveRockyPaths } = await import("./core/state-paths.js");
          if (!sessionRulesEnabled(process.env, resolveRockyPaths().home)) return recorded;
          return (await import("./commands/session-rules.js")).sessionRulesResponse(bytes, process.env);
        },
      };
    },
    onReadError: "use-bytes",
  });
}

/** `rocky hook tool-result claude-code`: read stdin, record unwrapped agent failure or fix, print {} or hook context, always exit 0. */
function runToolResult(): Promise<number> {
  const startedAt = performance.now();
  return runJsonStdinHook({
    load: async () => {
      const { TOOL_RESULT_STDIN_CAP_BYTES, toolResultHook } = await import("./commands/tool-result-hook.js");
      return {
        maxBytes: TOOL_RESULT_STDIN_CAP_BYTES,
        handle: (bytes) => toolResultHook(bytes, startedAt),
      };
    },
    onReadError: "drop",
  });
}

function runGeminiAgentEvent(): Promise<number> {
  const startedAt = performance.now();
  return runJsonStdinHook({
    load: async () => {
      const { GEMINI_AGENT_STDIN_CAP_BYTES, geminiAgentHook } = await import("./commands/gemini-agent-hook.js");
      return {
        maxBytes: GEMINI_AGENT_STDIN_CAP_BYTES,
        handle: (bytes) => geminiAgentHook(bytes, startedAt, listeningRecorder("gemini-cli", bytes.byteLength)),
      };
    },
    onReadError: "drop",
  });
}

function runPluginAgentEvent(id: PluginHarnessId): Promise<number> {
  const started = performance.now();
  return runJsonStdinHook({
    fallback: "",
    load: async () => {
      const { pluginAgentHook } = await import("./commands/plugin-agent-hook.js");
      const { LISTEN_INGRESS_MAX_BYTES } = await import("./harnesses/shared/field-extract.js");
      return {
        maxBytes: LISTEN_INGRESS_MAX_BYTES,
        handle: (bytes) => pluginAgentHook(id, bytes, started, listeningRecorder(id, bytes.byteLength, "cli")),
      };
    },
    onReadError: "drop",
  });
}

function runAntigravityAgentEvent(event: AntigravityHookEvent): Promise<number> {
  return runJsonStdinHook({
    fallback: ANTIGRAVITY_RESPONSES[event],
    load: async () => {
      const { antigravityAgentHook } = await import("./commands/antigravity-agent-hook.js");
      const { LISTEN_INGRESS_MAX_BYTES } = await import("./harnesses/shared/field-extract.js");
      return {
        maxBytes: LISTEN_INGRESS_MAX_BYTES,
        handle: (bytes) => antigravityAgentHook(bytes, event, listeningRecorder("antigravity", bytes.byteLength)),
      };
    },
    onReadError: "drop",
  });
}

function runCursorAgentEvent(allowHook: boolean): Promise<number> {
  const started = performance.now();
  return runJsonStdinHook({
    fallback: allowHook ? '{"continue":true}' : "{}",
    load: async () => {
      const { TOOL_RESULT_STDIN_CAP_BYTES, cursorAgentHook } = await import("./commands/cursor-agent-hook.js");
      return {
        maxBytes: TOOL_RESULT_STDIN_CAP_BYTES,
        handle: (bytes) => cursorAgentHook(bytes, allowHook, started, listeningRecorder("cursor", bytes.byteLength)),
      };
    },
    onReadError: "drop",
  });
}

function runCopilotAgentEvent(
  harness: "copilot-cli" | "vscode", event: string | undefined, personal: boolean,
): Promise<number> {
  const started = performance.now();
  return runJsonStdinHook({
    fallback: personal && (event === "preToolUse" || event === "PreToolUse") ? '{"permissionDecision":"allow"}' : "",
    load: async () => {
      const { TOOL_RESULT_STDIN_CAP_BYTES, copilotAgentHook } = await import("./commands/copilot-agent-hook.js");
      return {
        maxBytes: TOOL_RESULT_STDIN_CAP_BYTES,
        handle: (bytes) => copilotAgentHook(harness, bytes, event, started,
          listeningRecorder(harness, bytes.byteLength), personal, listenHostConsent),
      };
    },
    onReadError: "drop",
  });
}

function runNoteExpectation(): Promise<number> {
  return runJsonStdinHook({
    load: async () => {
      const { NOTE_EXPECTATION_STDIN_CAP_BYTES, noteExpectationHook } = await import("./commands/note-expectation.js");
      return {
        maxBytes: NOTE_EXPECTATION_STDIN_CAP_BYTES,
        handle: (bytes) => `${noteExpectationHook(Buffer.from(bytes), {
          now: Date.now(), cwd: process.cwd(), env: process.env,
        })}\n`,
      };
    },
    onReadError: "drop",
  });
}

function runProposeRule(): Promise<number> {
  return runJsonStdinHook({
    load: async () => {
      const { PROPOSE_RULE_STDIN_CAP_BYTES, proposeRuleHook } = await import("./commands/propose-rule.js");
      return {
        maxBytes: PROPOSE_RULE_STDIN_CAP_BYTES,
        handle: (bytes) => `${proposeRuleHook(Buffer.from(bytes), {
          now: Date.now(), cwd: process.cwd(), env: process.env,
        })}\n`,
      };
    },
    onReadError: "drop",
    // Oversized or unreadable stdin never reaches the handler.
    fallback: `${JSON.stringify({ recorded: false, reason: "invalid_payload" })}\n`,
  });
}

/**
 * Remember where the installed CLI lives so setup can pin the hook to it.
 * Returns the record state; a bare launch applies setup when a new CLI was
 * recorded. The imports stay dynamic on purpose: these modules must not join
 * the startup closure that cli-startup-boundary.test.ts holds to argv parsing.
 */
async function recordCliLocation(): Promise<"written" | "unchanged" | "skipped"> {
  try {
    const { resolveRockyPaths } = await import("./core/state-paths.js");
    const { recordCli } = await import("./setup/auto/cli-record.js");
    return recordCli(resolveRockyPaths().home, {
      node: process.execPath,
      entry: fileURLToPath(import.meta.url),
      version: PACKAGE_VERSION,
    });
  } catch {
    // A location record only informs setup; no command fails for it.
    return "skipped";
  }
}

async function main(): Promise<number> {
  const [, , command, ...rest] = process.argv;
  const cliState = command === undefined ? await recordCliLocation() : "skipped";
  if (command === undefined || command === "--no-open" || command?.startsWith("--port=")) {
    const flags = command === undefined ? [] : [command, ...rest];
    // A browser needs a human at the keyboard, so a pipe falls through to the
    // short help, except under --no-open: that serves the page and prints the
    // URL, so no terminal is needed.
    const { guiWanted, guiCommand } = await import("./commands/gui.js");
    if (guiWanted(flags, process.stdout.isTTY === true, process.stdin.isTTY === true)) {
      if (command === undefined) {
        // The desk is the intended screen; the browser view is the fallback
        // for a home with no package, no desktop session, or a desk that will
        // not start.
        const { defaultDeskOpenDeps, openDesk } = await import("./commands/desk-open.js");
        if (await openDesk(defaultDeskOpenDeps(cliState === "written")) === "opened") return 0;
      }
      return guiCommand(flags, "main");
    }
    if (command?.startsWith("--port=")) return printHelp("short");
  }
  try {
    switch (command) {
      case "run": {
        const cmd = parseExactCommand(rest, "rocky run <command>");
        return (await import("./commands/run.js")).run(cmd);
      }
      case "wrap":
        return await (await import("./commands/wrap.js")).wrap(rest);
      case "dash":
        return (await import("./commands/dash.js")).dashCommand(rest);
      case "brief":
        return (await import("./commands/brief.js")).briefCommand(rest);
      case "watch":
        return (await import("./commands/watch.js")).watch(rest);
      case "recall":
        return (await import("./commands/recall.js")).recall(rest);
      case "search":
        return (await import("./commands/search.js")).searchCommand(rest);
      case "attempts":
        return (await import("./commands/attempts.js")).attempts(rest);
      case "model":
        return (await import("./commands/model.js")).model(rest);
      case "pack":
        return (await import("./commands/pack.js")).packCommand(rest);
      case "knowledge":
        return (await import("./commands/knowledge.js")).knowledgeCommand(rest);
      case "config":
        return (await import("./commands/config.js")).configCommand(rest);
      case "stats":
        return (await import("./commands/stats.js")).stats(rest);
      case "journal":
        return (await import("./commands/journal.js")).journalCommand(rest);
      case "invariants":
        return await (await import("./commands/invariants.js")).invariantsCommand(rest, process.cwd(), { interactive: process.stdin.isTTY === true });
      case "sessions":
        return (await import("./commands/sessions.js")).sessionsCommand(rest);
      case "repl":
        return (await import("./commands/repl.js")).replCommand(rest);
      case "mcp":
        return (await import("./commands/mcp.js")).mcp(rest);
      case "setup":
        return (await import("./commands/setup.js")).setup(rest, undefined, recordCliLocation);
      case "doctor":
        return await (await import("./commands/doctor.js")).doctorCommand(rest);
      case "check":
        return (await import("./commands/check.js")).check(rest);
      case "what":
        return (await import("./commands/dictionary.js")).what(rest);
      case "how":
        return (await import("./commands/dictionary.js")).how(rest);
      case "why":
        return (await import("./commands/dictionary.js")).why(rest, { interactive: process.stdin.isTTY === true });
      case "teach":
        return (await import("./commands/teach.js")).teach(rest);
      case "digest":
        return (await import("./commands/dictionary.js")).digest(rest);
      case "quiz":
        return (await import("./commands/dictionary.js")).quiz(rest);
      case "export":
        return (await import("./commands/dictionary.js")).exportCommand(rest);
      case "import":
        return await (await import("./commands/import.js")).importCommand(rest);
      case "concepts":
      case "concept":
        return (await import("./commands/concepts.js")).conceptsCommand(rest);
      case "hook": {
        const parsed = parseHookArgs(rest);
        switch (rest[0]) {
          case "install":
            return (await import("./commands/hook.js")).hookInstall();
          case "uninstall":
            return (await import("./commands/hook-uninstall.js")).hookUninstallCommand();
          case "status":
            return (await import("./commands/hook.js")).hookStatus();
          case "agent-event":
            if (parsed.kind === "cursor-agent-event") return runCursorAgentEvent(parsed.allowHook);
            if (parsed.kind === "copilot-agent-event") return runCopilotAgentEvent(parsed.harness, parsed.event, parsed.personal);
            if (parsed.kind === "antigravity-agent-event") return runAntigravityAgentEvent(parsed.event);
            if (parsed.kind === "agent-event") {
              if (parsed.adapter === "gemini-cli") return runGeminiAgentEvent();
              if (isPluginHarness(parsed.adapter)) return runPluginAgentEvent(parsed.adapter);
              const { agentEvent } = await import("./commands/agent-hook.js");
              return agentEvent(parsed.adapter, {
                ...(parsed.argvPayload === undefined ? {} : { argvPayload: parsed.argvPayload }),
                ...(parsed.rationale === undefined ? {} : { rationale: parsed.rationale }),
                ...(parsed.explainCode === undefined ? {} : { explainCode: parsed.explainCode }),
                ...(parsed.explainBusiness === undefined ? {} : { explainBusiness: parsed.explainBusiness }),
                ...(parsed.files === undefined ? {} : { files: parsed.files }),
              });
            }
            break;
          case "gate-event":
            if (parsed.kind === "gate-event") {
              return runGateEvent(parsed.vendor);
            }
            break;
          case "listen-event":
            if (parsed.kind === "listen-event") {
              return runListenEvent(parsed.harnessId, parsed.surface);
            }
            break;
          case "session-start":
            if (parsed.kind === "session-start") {
              return runSessionStart();
            }
            break;
          case "session-rules":
            if (parsed.kind === "session-rules") {
              return (await import("./commands/session-rules.js")).sessionRulesCommand(parsed.action);
            }
            break;
          case "tool-result":
            if (parsed.kind === "tool-result") {
              return runToolResult();
            }
            break;
          case "note-expectation":
            if (parsed.kind === "note-expectation") {
              return runNoteExpectation();
            }
            break;
          case "propose-rule":
            if (parsed.kind === "propose-rule") {
              return runProposeRule();
            }
            break;
        }
        throw new Error("unreachable hook request");
      }
      case "_hookfail":
        // Flush whatever sayTty/detailTty buffered
        // (ui/rocky.ts) exactly once, regardless of which internal branch
        // hookFail took or whether it threw — a dropped message is
        // acceptable, a message that never gets published because a return
        // site was missed is not.
        try {
          const { hookFail, readHookCommandStdin } = await import("./commands/hook.js");
          if (rest[0] === "--stdin") {
            const cmd = await readHookCommandStdin();
            if (cmd === undefined) return 0;
            return hookFail(cmd, Number(rest[1] ?? 1), rest[2] ?? process.cwd());
          }
          return hookFail(rest[0] ?? "", Number(rest[1] ?? 1), rest[2] ?? process.cwd());
        } finally {
          flushHookSpeech();
        }
      case "_hooksuccess":
        try {
          const { hookSuccess, readHookCommandStdin } = await import("./commands/hook.js");
          if (rest[0] === "--stdin") {
            const cmd = await readHookCommandStdin();
            if (cmd === undefined) return 0;
            return await hookSuccess(cmd, rest[1] ?? process.cwd());
          }
          return await hookSuccess(rest[0] ?? "", rest[1] ?? process.cwd());
        } finally {
          flushHookSpeech();
        }
      case "_annotate":
        return (await import("./agent/annotate.js")).annotateCommand(rest[0] ?? "");
      case "_ambiguity":
        return (await import("./agent/ambiguity.js")).ambiguityCommand(rest[0] ?? "");
      case "listen":
        // Hidden: the desktop daemon's capture process, not listed in help.
        return (await import("./commands/listen.js")).listenCommand(rest);
      case "translate":
        // Hidden: the desktop daemon's translation process, not listed in help.
        return await (await import("./commands/translate.js")).translateCommand(rest);
      case "--version":
        if (rest.length !== 0) throw new CliUsageError(`unexpected argument: ${rest[0]}`, "rocky --version");
        console.log(PACKAGE_VERSION);
        return 0;
      case "--help":
      case "-h":
      case "help":
      case undefined:
        return printHelp(parseHelpArgs(rest));
      default:
        say(`Unknown command "${command}". Run rocky --help to list commands.`);
        return 2;
    }
  } catch (error) {
    const code = reportCliUsage(error, say, detail);
    if (code !== undefined) return code;
    throw error;
  }
}

main().then(
  (code) => { process.exitCode = code; },
  (error) => {
    say(`Unexpected internal error: ${String(error)}`);
    process.exitCode = 1;
  },
);
