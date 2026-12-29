# Rocky behavior and safety reference

This is the detailed reference behind the shorter [project README](../README.md). It records current command behavior, evidence formats, setup transactions, recovery behavior, and platform limits. These implementation details do not restrict future architecture; see [Architecture changes](../CONTRIBUTING.md#architecture-changes) when proposing a different design.

Rocky is a local CLI that keeps track of what you and your AI have already been through, so the second time an error appears, the answer comes from your own history — not from twenty minutes of googling.

**Teaching modes exist inside individual agents. Rocky is the layer that remembers what you learned — passive, cross-tool, and permanent.** Plan 01 of the v0.5 Nervous System and the Plan 02 dictionary/teaching surfaces ship in v0.5.0. The longer-term mission is simple: make users not forget the fundamentals.

## Why

Developers run around five search sessions a day just looking things up (Sadowski et al., FSE 2015), and debugging lookups are among the most frequent and most difficult of them (Xia et al., EMSE 2017). A lot of that time is spent *re-finding* solutions we already had once. Human memory drops them. Nothing in the toolchain catches them.

Code nobody understands has a measured price as well. GitClear's 2025 analysis found the share of changed lines associated with refactoring falling from 25% in 2021 to under 10% in 2024 — the first year on record in which copy/pasted lines outnumbered moved ones — and its 2026 follow-up reports duplicated blocks up 81%, constructs that mask errors up 47%, and changes touching code older than a year down 74% since 2023. Those are measurements of code, not of comprehension, and neither those reports nor this project attributes the debt to any particular group of developers.

Rocky is *built to* attack that cost: fewer agent runs wasted on ambiguous direction, fewer misunderstanding loops, less debugging déjà vu. That is stated design intent for planned work, not a measured result — this project publishes no saving percentage it has not measured.

The longer arc of this project is what we call the comprehension guardian: in an era where AI generates code faster than anyone reads it, Rocky's job is to make sure the human still understands what got built. See [scientific grounding](scientific-grounding.md) for the research this is built on.

## The learning loop

**The learning loop.** You get smarter, so your AI gets more effective. Better AI work gives you better material to learn from, so you get smarter again. Rocky exists to keep that loop spinning—because the opposite loop is a risk worth resisting.

This is Rocky's v0.5 product hypothesis, not an established outcome. "More effective" means that a better-informed user can provide sharper direction, context, choices, and verification; it does not mean the model weights change. Rocky's impact on understanding still has to be tested through dogfooding and user research.

Two loops run in opposite directions:

- **The loop worth resisting** — the AI gets more capable, more of the thinking gets handed over, understanding and vigilance erode, intent and verification get worse, and the results get harder to judge at all.
- **The learning loop** — you understand more, your intent and decisions get sharper, the AI's work in your hands gets more useful, and that work becomes the material you learn from next.

The arrow that usually breaks is *AI output → you learn from it*. Each arrow maps to one mechanism rather than to a slogan. As of v0.5.0, Plan 01 and the dictionary/teaching surfaces of Plan 02 are implemented:

| Arrow kept alive | Mechanism | Role | Boundary |
|---|---|---|---|
| AI output → your understanding | Nervous system | Shows the concrete mechanism behind your intent and the agent's change | Plan 01 implemented |
| AI output → your understanding | Intent→mechanism dictionary | Shows the concrete mechanism behind your intent and the agent's change | Plan 02 implemented |
| Your understanding → next intent | Reverse lookup (mechanism→intent) | Returns the intent you actually stored, with its change ID and time | Plan 02 implemented |
| Your intent → AI output | Ambiguity surfacing | Shows the several mechanisms one of your own words has already produced, and lets you pick | Plan 02 implemented |
| Your articulation → memory | The ambiguity question | One question turns a one-line answer into a journal entry and a dictionary entry | Plan 02 implemented |
| Memory → next decision | Recall | Carries a cross-session lesson into a new decision | Plan 01 implemented/current |
| Memory → next decision | Digest | Carries a cross-session lesson into a seven-day summary | Plan 02 implemented |
| Memory → next decision | Memory circuit breaker | Flags repeated approaches as planned negative knowledge | Plan 02 deferred |

The claim stops there: better direction from you, never a smarter model.

> "You teach, it remembers. It reminds, you understand."

That companion line is an original Rocky project tagline, not a quotation from an external source.

## Install

```bash
npm install -g @poggufanz/rocky-cli
```

Current release: `@poggufanz/rocky-cli@3.0.0`. One install includes the `rocky` CLI and its MCP server. The tool catalog includes the `note_expectation` and `propose_rule` write tools. The unrelated unscoped `rocky-cli` package is not this project and Rocky never installs, upgrades, or removes it. The binary name remains `rocky`, so npm reports any local binary-name conflict through its normal install behavior.

Repository layout: a fresh clone of the canonical upstream repository (`https://github.com/poggufanz/rocky.git`) is the package root; run `npm install`, `npm test`, and `npm pack` there. In this outer workspace, that same package root is the `rocky/` directory. Canonical developer branch is `main`; `iq` is a remediation branch, not a second release line.

Requires Node 18+.

Set an absolute `ROCKY_HOME` to move Rocky's own state directory. Paths below shown under `~/.rocky` follow that override; `.bashrc`, host configuration, legacy voice skill backups, and setup recovery artifacts do not.

Register Rocky with detected MCP hosts after installation:

```bash
rocky setup
rocky setup --agent-hooks
rocky setup --uninstall-agent-hooks
rocky setup --status
```

`rocky setup` configures detected hosts with sanitized MCP exposure after consent. By itself it never edits `.bashrc`, installs or pulls an Ollama model, or enables local AI. Shell integration is a separate `rocky hook install` step. While desk consent is approved, `rocky setup --remove`, `--uninstall-agent-hooks`, and `--uninstall-desk-hooks` refuse. Use the desktop app's Settings or Remove Rocky for Desk-managed settings. See the [Codex agent hooks section](#codex-agent-hooks) for Codex hook removal.

Codex registration is capability-gated, not a name-only mutation: Rocky proves the existing Rocky entry originates from the base user config layer through Codex's official app-server config protocol, then writes with a version-checked compare-and-swap. Whenever provenance, capability, or version cannot be proven, Rocky falls back to manual instructions.

Proving that runs a real `codex app-server` process against your live `$CODEX_HOME`: a plain `rocky setup` starts two (one to inspect for consent, one to configure), `rocky setup --check` starts one, and app-server startup can create Codex-local state independent of `~/.rocky/`. Any destructive Codex change (a replace or a `--remove`) first writes a private recovery copy of the entry it is about to change under `$HOME/.rocky-setup-recovery/`. A successful replace deletes that copy once the new entry is verified; a successful `--remove` does not — the copy stays as your manual undo, and Rocky prints its exact path in the result.

Claude Code registration goes through a private stage. Rocky clones the effective `.claude.json` into a private copy, proves the surrounding policy is unchanged, runs the official Claude CLI only against that copy, audits that only the Rocky entry changed, then publishes the audited bytes through a recoverable transaction.

That staged path does not activate in this release. Rocky ships no complete Claude Code policy manifest, so any `rocky setup` run that still has to write reports `claude-code: failed` with `Claude Code policy-equivalent automation is unavailable; use manual registration` and exits 1. Rocky prints the exact CLI argv to paste; run it yourself. Once the entry exists, later runs report `claude-code: already-configured`.

Older releases could install a managed voice skill for Codex and Claude Code. That option is gone. `rocky setup --check` and `rocky setup --status` report a leftover copy, for example `legacy voice skill codex: installed; rocky setup --remove removes it.`, and `rocky setup --remove` moves a managed copy into that host's backup folder after the same consent as the rest of the removal. A copy whose files changed after install, or that carries no Rocky ownership marker, is reported and left in place for you to delete. These results never change the exit code; an unexpected failure to move a managed copy makes `--remove` exit 1. While desk consent is approved, `rocky setup --remove` refuses; use the desktop app's Settings or Remove Rocky instead.

Gemini CLI's Rocky MCP registration uses `~/.gemini/settings.json` on Windows, macOS, and Linux. Antigravity uses `~/.gemini/config/mcp_config.json` when a CLI profile or shared config directory is present. An existing `~/.gemini/antigravity` directory takes precedence and uses its own `mcp_config.json`.

Desk approval enables automatic setup for detected, verified harnesses and keeps existing owned MCP registrations in scope. Use the individual harness control in Desk Settings to add new targets for a detected harness awaiting verification.

### Codex agent hooks

```bash
rocky setup --agent-hooks --harness codex
rocky setup --agent-hooks-status --harness codex
rocky setup --remove-agent-hooks --harness codex
```

Rocky installs `UserPromptSubmit`, `PostToolUse` for `apply_patch`, and `Stop` command hooks in `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`). Use an existing private Codex home directory. `rocky setup --agent-hooks` without `--harness` also offers to install Codex hooks when it detects that directory. Installation requires confirmation in an interactive terminal, including when you pass `--yes`. After installation, open `/hooks` in Codex, review the command hooks Rocky added, and mark them trusted before they can run. Rocky verified this hook format with Codex CLI `0.171.0`.

Rocky expects strict JSON with only `hooks` and an optional string `description` at the top level. It refuses updates if the file contains comments, trailing commas, or unknown top-level keys. For agent-hook install, status, and removal, Rocky opens `$CODEX_HOME/config.toml` in read-only mode to check for inline hook tables such as `[hooks]` or `[[hooks.UserPromptSubmit]]`. Resolve inline hook conflicts before installing or removing Rocky’s hooks. After writing the hooks, Rocky prints a manual Codex TOML entry for the optional `notify` callback. To enable it, add the printed `notify = [...]` entry at the top level of `config.toml`.

`--status` is an alias for `--agent-hooks-status` and `--uninstall-agent-hooks` is an alias for `--remove-agent-hooks`. Scoped removal takes out only Rocky’s entries in the Codex hook file. If you added Rocky’s `notify` entry, remove it manually to disable the callback.

### Rocky Desk capture

Rocky Desk captures live activity and builds change cards from Claude Code and Codex CLI hooks. With Desk consent and Codex enabled, Rocky adds its `rocky-hook desk-hook codex` commands to `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`). In Codex, open `/hooks`, review the Rocky Desk commands, and mark them trusted before they can run.

The development checkout also provides JSON hook adapters for Gemini CLI, Cursor, Copilot CLI, and Antigravity, with shared repository-hook handling for Copilot CLI and VS Code Local. OpenCode uses a managed plugin, and Pi and oh-my-pi use managed extensions. Gemini CLI 0.49.0 has a fixture captured with offline model replay. For the other new adapters, live capture coverage remains unverified. Use each detected harness's control in Desk Settings to enable new targets that await verification.

Disabling Codex in Desk Settings or choosing **Remove Rocky** removes the Desk-managed Codex hook entries. For separately installed Codex agent hooks, use `rocky setup --remove-agent-hooks --harness codex` after clearing Desk consent with **Remove Rocky**. Verify that `rocky setup --agent-hooks-status --harness codex` reports `absent`.

## Nervous System (v0.5.0)

Plan 01 ships in v0.5.0. Rocky captures the user prompt, every unique edited path within a documented 64-event adapter cap and 8-file durable triple cap, small capped excerpts, and the agent's stated rationale. Path identity trims whitespace, uses `/` separators, collapses duplicate separators and `.` segments, and is case-insensitive on a known Windows origin (case-sensitive on a known POSIX origin); `..` is never resolved. Durable triples carry origin platform and cwd for identity, preserve case when origin is unknown, and carry exact `truncatedFiles` counts only when coverage is proven, with a `coverageStatus` (`complete`, `truncated`, or `unknown`) plus per-file provenance (`tool-observed`, `git-diff-inferred`, or `unknown`); turn baselines make pre-existing dirty state and commit-before-Stop explicit. Events pass through a transient private spool before Rocky redacts secrets and writes one durable `triple` record to local `~/.rocky/memory.jsonl`; Rocky state stays private, with `0600` files where the platform supports those modes. `rocky why` and MCP `why_file` disclose incomplete coverage separately from response-byte truncation when a requested path may have been omitted.

The current hook-based capture implementation adds no new egress or background process. Rocky does not capture screens or keystrokes, and never rewrites or submits a prompt. It adds text to a session only as hook context: short notes from the hooks you install, and, only after `rocky hook session-rules on`, your own rules at the start of a Claude Code session. With Ollama disabled or unavailable, deterministic degraded annotation still records the evidence. An optional configured loopback Ollama may compact only rationale, tags, and the passive label; it never changes the captured intent, path, or excerpt evidence. Rationale is quoted, untrusted hearsay — never fact and never hidden chain-of-thought.

Claude Code setup via `rocky setup --agent-hooks` asks for explicit consent before changing settings. It writes five Claude Code events (`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `PostToolUseFailure`, and `Stop`), plus the optional `PreToolUse` hook: `PostToolUse` holds two groups (`Edit|Write|MultiEdit|NotebookEdit` for `hook agent-event claude-code`, and `Bash|PowerShell` with `async: true` for `hook tool-result claude-code`), and `PostToolUseFailure` holds `Bash|PowerShell` (sync, `timeout: 5`) for `hook tool-result claude-code`. Use a pre-created private parent for the settings file (mode `0700` where supported): `~/.claude` by default, or `$CLAUDE_CONFIG_DIR` when that variable is set. Rocky fails closed when that parent is missing. When `CLAUDE_CONFIG_DIR` is set, setup uses `$CLAUDE_CONFIG_DIR/settings.json`, prints the path it used, and refuses an empty or non-canonical value. When `settings.json` already exists, a write keeps a recovery copy of the previous bytes in `.settings.json.transaction-*/displaced` inside the Claude config directory; only the latest completed copy is kept, it can include secrets the settings file held, and setup reports it only when its bytes differ from what setup read. When desk hooks are installed in the same settings file, `rocky setup --desk-hooks` and automatic setup remove the three `agent-event` entries and keep the `SessionStart` (`hook session-start claude-code`), `PostToolUse` and `PostToolUseFailure` (`hook tool-result claude-code`), and `PreToolUse` entries; removing desk hooks does not put the `agent-event` entries back (run `rocky setup --agent-hooks` if needed).

Claude Code capture requires hook payload field `prompt_id`; without `prompt_id`, Rocky records nothing and never merges turns (this applies to passive turn capture; `SessionStart` and `hook tool-result claude-code` check `hook_event_name` and `session_id` without requiring `prompt_id`). `rocky setup --agent-hooks` and `rocky setup --status` print this capability boundary alongside their setup/status output. Setup status scope is host/MCP registration via rocky setup --check and agent-hook state/capability; spool and Ollama/model health are not checked.

`rocky hook tool-result claude-code` is the private Claude Code `PostToolUse` and `PostToolUseFailure` endpoint for unwrapped `Bash` and `PowerShell` tool calls. It reads JSON from stdin up to a `1 MiB` cap (dropping over-cap or unreadable input), waits at most `1 s` for the memory lock, writes no memory record on a busy lock or an unreadable recent window (appending a `kind: "skip"` row to `advisories.jsonl` on `PostToolUseFailure` unless `ROCKY_ATTEMPT_ADVISORY=off`), prints `{}` (or, on an eligible delivered `PostToolUseFailure`, a `PostToolUseFailure` `additionalContext` payload carrying the [prior-attempts note](#prior-attempts-note)), and exits `0` on valid invocations (invalid arguments exit `2`). Commands wrapped in `rocky run` or `rocky watch`, undecidable command forms, interrupted calls, and background calls are skipped silently (with a `kind: "skip"` row recorded in `advisories.jsonl` on `PostToolUseFailure` unless `ROCKY_ATTEMPT_ADVISORY=off`). On `PostToolUseFailure`, the hook receives the tool `error` text (combined stdout and stderr), requires a leading `Exit code <N>` line with a non-zero 32-bit signed integer (a zero exit code or missing header is skipped), and skips the write when a shell-hook failure (`origin: "hook"`) for the same reliable command identity and directory was recorded within `5 s`; otherwise it stores only the bounded, redacted excerpt, normalized signature, and fingerprint — the same as `rocky run` — in an `origin: "agent"` `failure` record stamped with `agent.session` and optional `agent.agentId` and `agent.toolUseId`. On `PostToolUse`, when `~/.rocky/pending` exists, it runs standard fix linking with the success's `agent` stamp (under the shared session compatibility rule in [How the memory works](#how-the-memory-works): unstamped failures remain eligible, while differing `session` values or two differing `agentId` values are excluded) and links that success to matching unresolved failures without claiming what changed.

`rocky hook note-expectation` is the private endpoint for the MCP write tool. [Broker details](#expectation-broker)

Plan 02 dictionary and teaching surfaces ship in v0.5.0. The commands read remembered triples and comprehension notes and keep original evidence intact:

```text
rocky what "move button down"
rocky what --ai "move button down"   # optional local Ollama ranking; deterministic fallback
rocky how "move button down"
rocky how --diff "move button down"  # show correlated git diff for latest mechanism
rocky why src/button.css
rocky why --diff src/button.css      # show correlated git diff alongside rationale
rocky why --all src/button.css       # also show stale, retired, and superseded reasons
rocky digest
rocky quiz
```

`what` is intent→mechanism lookup. `what --ai` can rank deterministic hits through configured loopback Ollama, then falls back to the same evidence when the model sleeps. `how` is a mechanism reminder. `why` quotes the agent's stated rationale for one file, then appends an `Agent changes to <file> (newest first)` section when local desk change cards record edits to that path (scanning the target repo's logs plus `_none.jsonl` and other repo logs for matching absolute or `~/…` paths up to `64` extra logs / `64 MiB` total read): up to 5 newest matching cards (timestamp, agent type, and prompt title) and up to 5 matched blocks per card (`symbol` or `file`, primary logic label chip, quoted `Agent said: "…". Recorded, not verified.` when recorded, and Bash attribution when `via` is `"bash"`, omitting `(via …)` for other `via` values; `+N more` appears when truncated, a `Sequence:` line appears under a card when its `sequence.edit_seqs` includes a block for that file—stating command and edit order, not cause—and when card coverage is incomplete—`file-size-cap`, `line-cap`, or `read-race`—`why` still prints the partial-read note even if zero cards matched; no source code or Listening diffs appear there). `--diff` can be passed to `why` or `how` to correlate and display the relevant git diff for the touched file using a three-tier strategy (head commit SHA, $\pm 60$s time window, or uncommitted changes), with secret scrubbing and bounded 5s execution. `digest` reports the last-seven-day intent pattern. `quiz` is explicit opt-in retrieval practice. Rocky never rewrites, injects, or submits the user prompt.

Change cards record one summary per agent turn or subagent (`file › symbol` blocks, structured logic labels, the agent's own words, and a step timeline), shown in the desktop app's "Done" list, appended to `rocky why`, and returned in MCP `why_file`. Labels come from AST/syntax-tree and file analysis, not AI; the stated "why" is always a quote of the agent, recorded and not verified; and code snippets or diffs appear only in the desktop app for repositories with capture consent. Turn recording and card building off anytime with the **Change cards** switch in desk Settings. In desk Settings, turning on **Translate agent words to the display language** prompts for download consent before fetching the local translator, lets card detail toggle translated quotes with **Show original**, and caches translations under `ROCKY_HOME/translate`.

Quiz uses newest eligible triples and comprehension notes, deterministic newest-first with stable id tie-breaks. Unchanged memory repeats same candidates; Rocky asks, reveals, and never grades. Useful deterministic lines sound like `Possible match for "move button down": a recorded intent became margin-top. Check the evidence.` and `Last time you said "move button down", it became margin-top. You may mean margin-top.` Rocky reports remembered evidence; it does not turn a guess into a fact.

The ambiguity question is Ollama-gated. After an intent append, Rocky may start one detached, non-blocking ambiguity check, and asks at most one question for that turn. It consults the intent plus remembered evidence only; it never reads project files. A question is curious, not a test. If Ollama is absent, fails, or is disabled, this advisory path disappears without blocking or changing the captured turn. Ignored questions are dropped and never repeated.

Export keeps ownership plain:

```text
rocky export --kind triple > triples.jsonl
rocky export --since 7d
```

Export writes filtered raw JSONL on stdout; its count line goes to stderr. `~/.rocky/memory.jsonl` is user-owned, append-only data: readable, back-up-able, and deletable by you. Triples can contain the verbatim user intent, capped paths/excerpts, and the agent's stated rationale. Rocky does not keylog or read screens. Sanitized MCP projection remains the default; raw exposure is explicit.

## Rationale capture and the gate (v0.7.0)

v0.7 adds a fourth evidence kind, `rationale`, alongside the triples above: Rocky now also remembers *why*, not just *what* and *how*. Evidence arrives through four lanes, ranked by how much of the agent's own words survive:

| Lane | Source | Fidelity |
| --- | --- | --- |
| `log-thinking` | Claude Code or DSH session logs, when a thinking block exists | raw |
| `log-response` | Claude Code session logs' response text, when no thinking block exists | summary |
| `notify` | Any agent calling `rocky hook agent-event <adapter> --rationale "<text>"` | summary |
| `human` | You at a terminal, via `rocky why --add "<text>" [--files a.ts,b.ts]`. Without a terminal, or inside an agent session, it is recorded as `notify` | summary |

Each stated reason has a standing that Rocky derives when it reads memory, never from a stored field. Its tier is `human` (you said it, or you accepted it), `test-anchored` (an agent proposal whose cited code is still intact in a test file), or `candidate` (an agent proposal, not reviewed). Its anchor status is `fresh`, `drifted`, `stale` (the code it quotes is no longer present), or `unanchored`. `rocky why <file>` and `rocky search` order reasons by tier first and hide stale, retired, and superseded ones; one line says how many stale reasons were hidden. `rocky why --all <file>` and `rocky search --all <query...>` show them too. A proposal recorded with `--supersedes <id>` takes the place of the agent proposal it names while it is neither retired nor stale, the condition it cites has not changed, and both were recorded in the same directory. A replacement you promoted counts only where its rule in `.rocky/invariants.md` can be seen; for `rocky why <file>`, that rule must guard the file. `rocky why <file>`, `why_file`, and the repository overview also need it to name a file and to be no older than the proposal it replaces. It never hides a reason a person wrote or accepted; only a person can retire or supersede one.

Reason status changes only by appending a new record; nothing already written is edited or deleted:

```text
rocky why --retire <id> [--reason "<text>"]   # hide a reason; Recorded reason retired.
rocky why --accept <id>                       # promote an agent proposal to the human tier
rocky why --supersede <old-id> <new-id>       # hide <old-id> and point it at <new-id>
rocky why --proposals [--stale] [--limit <n>] # list pending proposals and stale rules in this repo (read-only)
```

Each appends one `kind: "rationale"`, `v: 1` record with `source` `retire`, `accept`, or `supersede`, `agent: "human"`, `target: <id>`, and, for `--supersede`, `supersededBy: <new-id>`, so older readers parse it without skipped lines and `rocky export` still exits 0. The id must name a recorded reason already in memory (`No recorded reason found with id <id>.` and exit 1 otherwise); `--supersede` also checks `<new-id>`, and `<new-id>` must differ from `<old-id>`. Malformed arguments are a usage error (exit 2). Inside an agent session (any non-empty `ROCKY_AGENT_SESSION`, malformed values included) all three refuse with `Only a human can change the status of a recorded reason.` and exit 1, because an agent must not raise or bury a reason's standing. Lifecycle records written by an agent never change standing.

These three commands, `rocky invariants --promote`, and `why --add` as a rule of yours need a terminal on standard input and no agent session. Rocky Desk passes `ROCKY_DESK_ACTION=1` for a status change or promotion a person confirmed there. If a terminal emulator does not give Node a terminal (some Git Bash windows do not), run the command in PowerShell or Windows Terminal. This keeps an agent whose commands run without a terminal from recording its own words as yours by accident. It is not a security boundary: an agent that is given a real terminal without `ROCKY_AGENT_SESSION` set counts as you, and a program running as you can fake a terminal or edit `memory.jsonl`.

### Your rules at the start of a session

`rocky hook session-rules on` makes the Claude Code `SessionStart` hook (installed by `rocky setup --agent-hooks` or `rocky setup --auto`) add your active rules to the session. `off` stops it, `status` reports it, `on` and `status` print what a session in the current directory starts with, or would start with while it is off, and `ROCKY_SESSION_RULES=on|off` overrides the saved setting. It is off by default.

- **Included:** reasons you recorded or accepted in this directory, then `.rocky/invariants.md`. Your rules are worded as rules to follow, ahead of repository documents and behind what the user asks for in the session. Text from `.rocky/invariants.md` belongs to the repository, so it has its own heading and no such precedence.
- **Left out:** agent notes and proposals nobody accepted, retired or replaced rules, rules whose cited code or file is gone, and rules older than the part of a very large memory file that Rocky reads.
- **Counted only:** rules whose code changed, rules longer than 440 characters, rules past the first 64 that name files, and rules that do not fit in 1,200 bytes. Your rules take the space before the repository's. A rule is never cut. Secrets are redacted as they are for MCP.
- **Nothing is added** on resume, when no rule applies, or when memory cannot be read. The session id is recorded either way.

### Rule proposals and repository invariants

`rocky why --propose "<claim>" --files a.ts[,b.ts] --quote '<path>:<text>' [--quote ...] [--supersedes <id>]` records a candidate reason (`source: "propose"`) about cited code. Seven deterministic checks run before anything is written, and the first failure refuses the proposal:

| Check | Rule |
| --- | --- |
| G1 privacy | A quote that secret redaction would change is refused, never stored redacted. |
| G2 bounds | The claim is 40–440 bytes after redaction; at most 3 files and 3 quotes; nothing is truncated. |
| G3 verbatim | Each quote must appear verbatim, exactly once, in its file inside the working directory. Only pointers are kept: path, line span, snippet hash, and up to 6 witness identifiers. The quoted text is discarded. |
| G4 specificity | The claim must name a witness identifier from the quoted code, an exported symbol of a cited file (a plain word such as `run` needs backticks, `run()`, "run function", or "function run", also when it is in the quote), or a cited file together with a specific identifier. |
| G5 duplicate | A claim nearly the same as an active, non-stale reason on a shared file is refused and names the existing id. |
| G6 rate cap | At most 15 proposals per repository in 24 hours (and at most 5 recorded proposals per MCP session). |
| G7 closed world | A claim with an exclusive quantifier (`only`, `never`, `always`, `must not`, and similar) without a quote from a test file is recorded as `candidate` with `exclusiveWarning: true`. |

The same gate backs the MCP write tool `propose_rule` (`claim`, `files`, `quotes[{ path, text }]`, optional `supersedes`, annotated with `idempotentHint: true`). It returns `{ recorded: true, id, files, citations, exclusiveWarning? }` or `{ recorded: false, reason, detail?, existingId? }`. A call with `rules` (one to three rules) returns `{ results }` instead: one such object per rule, each with its `index`, so a refused rule does not block the others. `partial_io` means a write failed partway, and its `results` list only what was recorded. Here `reason` is a gate code such as `quote_not_found`, `low_specificity`, `duplicate`, or `rate_limited`. Each MCP server session enforces an in-memory cap of 5 recorded proposals (duplicates and gate rejections do not consume session budget; once reached, subsequent calls return a non-error structured `{ recorded: false, reason: "rate_limited", detail }` decline). `propose_rule` is enabled by default whenever MCP write tools are enabled and stays outside the health-checked catalog: set `ROCKY_PROPOSE_RULE=off` or create `<ROCKY_HOME>/propose-rule-off` to hide it from `tools/list` and reject calls, or use `ROCKY_MCP_WRITE=off` / `<ROCKY_HOME>/mcp-write-off` to turn off all MCP write tools (`ROCKY_PROPOSE_RULE=on` and `<ROCKY_HOME>/propose-rule-on` remain harmlessly compatible). A proposal stays in its agent tier until a person runs `rocky why --accept <id>` or `rocky invariants --promote <id>`. Use `rocky why --proposals [--stale] [--limit <n>]` (default limit 20, max 50, strictly read-only) to inspect unreviewed proposals (ordered `test-anchored` first, then `candidate`, newest first) and stale rules hidden from default reads in the current repository, with each record's `<id>` printed for direct triage.

A repository can also declare invariants in `.rocky/invariants.md` at its root. Rocky reads the file live (at most 128 KiB, never through a symlink) and shows each block as a `repo-invariant` reason, ranked above every recorded tier, for files matching its `Guarded by:` globs. Blocks are separated by blank lines:

```text
Id: inv-3f9a1c2b7d40
Invariant: Payment retries at most once
Guarded by: src/payment/**, src/billing/charge.ts
Why: duplicate settlement
Witness: retryOnce, MAX_RETRIES
Promoted-from: 0b1c…
Since: 2026-12-05
```

`Invariant:` and `Guarded by:` are required. `Why:`, `Id:`, `Witness:`, `Promoted-from:`, and `Since:` are optional; `Id:` may come before the `Invariant:` line of its block. `Witness:` lists identifiers expected in guarded files: fewer than half present marks the invariant `drifted`, but a repo invariant is never stale and never hidden. `Since:` is a date; a future or unparseable date is clamped, never used to drop the block. Unknown lines are ignored. `rocky invariants` lists the parsed blocks and flags globs that match no tracked file.

`rocky invariants --promote <id> [--yes]` copies one recorded reason into that file. It refuses (exit 1) a missing id, a status-change record, a reason already promoted, retired, or superseded, a reason with no files or with a file path containing a comma, and a stale reason (re-verify or replace it first); a malformed id is a usage error (exit 2). Inside an agent session, or without a terminal, it refuses with `Only a human can promote a recorded reason.` It prints the block it would write, with `Id: inv-<12 hex>` derived from the reason's files and text, `Guarded by:` from its files (relative to the repository root), `Witness:` from its citations, `Promoted-from: <id>`, and today's UTC date as `Since:`. With no `--yes` it then asks `[y/N]`; if it cannot ask, it refuses with `Promotion needs confirmation; pass --yes to write .rocky/invariants.md.` The file is replaced atomically and only if it did not change since it was read; an unfinished earlier write to it must be recovered first, and committed write leftovers are removed so `.rocky/` holds only the file. Blocks without `Id:` keep their order at the top and `Id:` blocks follow sorted by id, so promotions on two branches touch separate places. Only after the file is written does Rocky append one `source: "promote"` lifecycle record (`target: <id>`, `invariantHash`); a failed or interrupted write appends nothing. Promotion is one-way: the local reason stays hidden from then on, even if a later commit deletes the block, so a removed invariant never comes back as a recorded reason. Commit `.rocky/invariants.md` to share it; a teammate without the local record sees the invariant once, not twice.

`rocky concepts` lists concepts a deterministic lexicon and matcher have matched across memory, with counts and any aliases you have taught it; `rocky concept <id>` shows newest-first evidence for one concept, and `rocky concept alias ["--retract"] "<phrase>" <id>` teaches or retracts one phrase. `rocky sessions [n]` lists work derived from memory at read time, grouped by directory and split on a 30-minute gap; `rocky sessions <index>` shows one session's evidence chronologically. `rocky repl [--ai]` keeps that lookup family — recall/what/why/how/concepts/sessions — in one loop instead of paying a fresh process start per call.

The Claude Code and DSH adapters read session logs Rocky did not write, at a bounded per-file offset, and never execute or trust their contents. The DSH adapter needs Node 22.15 or newer at runtime for built-in zstd support; on an older Node, Rocky feature-detects the gap and skips DSH logs rather than guessing. Codex and Gemini session-log adapters remain deferred. Codex’s local session format has drifted to a SQLite hybrid, and Gemini persists no thoughts to read. Codex can send events through its agent hooks and optional `notify` callback. Gemini can use the universal `notify` lane. [Codex agent hooks](#codex-agent-hooks)

A Claude Code PreToolUse hook, installed by default with `rocky setup --agent-hooks` and dispatched through `rocky hook gate-event claude-code`, is advisory only: before an `Edit`/`Write`/`MultiEdit` tool call it prints `{}` or an `additionalContext` note (prompt clarity or failure-cycle) or, only when `<ROCKY_HOME>/fixtouch-on` exists, an earlier-record note for a file that was edited between a failing and a passing run of the same command. That note reads only `<ROCKY_HOME>/derived/attempts-hot.json`. Rocky rebuilds the file after a confirmed fix and ignores it once it is 7 days old. The note shows once per session and file (tracking the 256 most recent keys per session). The hook never denies an edit. Opt out at install with `--no-rationale-gate`. An unlinked file has no rationale evidence yet; that is a first-class honest state Rocky discloses, not a gap it papers over. Resolution lines no longer claim Rocky remembers the fix method itself — only that a fix command later succeeded; the mechanism stays the agent's own unread history.

## Usage

Run anything failure-prone through Rocky:

```bash
rocky run "npm run build"
rocky run "docker compose up"
rocky run "python manage.py migrate"
```

What happens:

- **The command runs exactly as normal.** Output streams through untouched; the exit code is preserved. Rocky prints only after your tool is done.

On native Windows, `rocky run` and `rocky watch` use `shell: true`, so `cmd.exe`'s practical command-line ceiling is around 8,191 characters (quoting and expansion can change the exact boundary). Rocky's audited boundary is a 7,111-character command that reaches the child successfully; a 9,111-character command may fail before normal child execution. A shell that starts and then reports an error is still a started child result, so its exit code 127 remains a real failure. Use a response file, configuration file, or script when a command is near this boundary. Rocky does not silently rewrite the command, change quoting, or switch its shell.
- **On failure**, Rocky fingerprints the error and files it. If it has recorded this exact error before, it says so. If the same command worked again after that earlier failure, it says that and adds that the change itself was not recorded; if a different command was what worked, it names it as a possibility only.
- **On success**, Rocky confirms a fix only for the same reliable command identity that failed in this directory within eight hours. A same-program-only match is kept separately as a possible association; it never resolves the failure. When a later run repeats an unresolved failure and no confirmed fix exists, Rocky shows the newest such association as one hedged candidate — never more than one, and never in place of a confirmed fix.

Ask its memory directly:

```bash
rocky attempts                           # every attempt at a recurring error
rocky recall "connection refused"
rocky recall "sharp"
rocky recall --ai "connection refused"   # optional configured loopback Ollama
rocky stats
rocky mcp                                # local MCP stdio server
```

The study compares sessions assigned to the `shown` and `held` groups. Run `rocky stats --attempts` to view the report. To start the study, the owner writes a UTC date (`YYYY-MM-DD`) or an ISO timestamp to `<ROCKY_HOME>/attempt-study-start`. The study stops at 300 primary units (the first eligible episode per session) or 120 days after the start, whichever comes first. Outcome numbers stay hidden until the study stops. The verdict uses the Newcombe 90% confidence interval for the difference in recorded pass rates on primary units (shown minus held). An interval entirely above zero gives `on` and calls for the note to default to on. An interval entirely below zero gives `off`. Otherwise, including when either group has no primary units, the verdict is `inconclusive`. Both `off` and `inconclusive` keep the note off. If the owner records friction in the Rocky journal, the owner keeps the note off regardless of the reported verdict. The report is read-only and writes nothing. Add `--json` to print the report as JSON.

Memory lives in `~/.rocky/memory.jsonl`. It is a text file you can read, grep, back up, and delete. Rocky records explicit terminal commands and errors plus the operational metadata needed to link them: working directory, time, exit code, fingerprints, origin, record IDs, and fix links. Rocky does not keylog and does not capture the screen.
Rocky may keep one advisory derived file next to it, `~/.rocky/memory.idx.jsonl` (fingerprint → file offsets plus a versioned header). It is a pure read accelerator: `memory.jsonl` stays the source of truth, and any version, size, timestamp, or corruption mismatch discards the sidecar and falls back to a full scan with explicit coverage. You can delete the sidecar at any time; Rocky rebuilds it lazily. Tail snapshots above the record or byte cap never write the sidecar or the in-memory snapshot cache.

The CLI contains no telemetry. The CLI itself runs no daemon in the current implementation; the optional desktop app runs one local background process that talks only over a pipe or socket owned by your user. Its external network egress is narrow and named. `rocky check`'s package-existence lookup against registry.npmjs.org is consent-gated, package names only, and fail-open when offline. The GUI model picker asks models.dev for its model catalogue: a plain GET of `https://models.dev/api.json`, cached on disk in `models-dev.json` under `ROCKY_HOME` for 24 hours, plus one logo GET whose path names the provider you configured. It sends no prompt, key, memory, or code, has no consent prompt, and fails open: an unreachable models.dev means an empty model list, never an error. The Main chat adds one more, and only when you configure a BYOK model: a code question sends your question, carved excerpts, and memory evidence to that model, redacted and capped; a memory-only question sends nothing. One opt-in ranking engine can also leave the machine: when `config.json` sets `decision.engine` to `jev` and a key is present (`TYPESAFE_API_KEY` or `OPENROUTER_API_KEY`, or one saved in Settings), `rocky teach` and the GUI's teach, ask, and chat answers send the query and at most ten redacted evidence snippets of up to 500 characters each to `api.typesafe.ai`, or to `openrouter.ai` when `decision.jevProvider` is `openrouter`. In the desktop app, optional quote translation downloads its engine from `registry.npmjs.org` and its models from `storage.googleapis.com` only after you turn the switch on and confirm the download, sends no text over the network, and translates locally on this machine. Everything else, including the local MCP server, reaches no external host at all. MCP uses local stdio and projects sanitized memory by default. Its only write tool, `note_expectation`, appends agent testimony to local memory. A configured cloud host may forward selected projected content under that host's own policy, so review the host and choose raw exposure only when you intend to share those fields. Optional AI calls only a separately managed Ollama service over loopback (`127.0.0.1`).

`ROCKY_VERBOSE=1` brings back the internal detail that default output leaves out: the raw counters, the stored record kinds (`triple` where default output says `intent`), record ids, and the labelled provenance line (`id`, `ts`, `source`, `agent`, `coverage`, `confidence`, `reason`) on `what`, `how`, and `why`. It changes wording only, never what Rocky hears or remembers. The surfaces that read it for the memory-coverage line are listed under How the memory works.

### `rocky wrap`

`rocky wrap [--harness <name>] -- <cmd> [args...]` runs an agent with inherited stdin, stdout, and stderr and returns its exit status. On POSIX, the foreground process group receives terminal Ctrl-C even if the agent's stdin is redirected. Rocky suppresses its `SIGINT` relay while in that foreground group, so a `SIGINT` addressed only to the wrapper PID leaves the agent running in that case. Supervisors can send `SIGTERM` to the wrapper PID for shutdown. To relay a PID-directed `SIGINT`, launch the wrapper in a new session without a controlling terminal.

The wrapper gives the child a Rocky session identifier and sends best-effort start and stop events when a Desk hook binary is available. Per-tool activity and stated rationale still require a supported capture integration or explicit reporting. On Windows, pass an interpreter for agents launched by a script.

## MCP tools

`rocky mcp` serves fourteen read-only tools plus write tools (`note_expectation` and, by default, `propose_rule`) in deterministic order. The read-only tools are `recall`, `recent_failures`, `stats`, `recall_with_ai`, `search_knowledge`, `fetch_record`, `why_file`, `teach_lookup`, `activity_recent`, `activity_for_file`, `bundles_list`, `bundle_get`, `session_timeline`, and `attempt_history`. When enabled, `note_expectation` and `propose_rule` appear at the end of `tools/list`; `ROCKY_MCP_WRITE=off` or `<ROCKY_HOME>/mcp-write-off` hides both, and `ROCKY_PROPOSE_RULE=off` or `<ROCKY_HOME>/propose-rule-off` hides only `propose_rule`. The five Listening tools (`activity_recent`, `activity_for_file`, `bundles_list`, `bundle_get`, and `session_timeline`) read Listening data from a consented repository, return metadata only (locators, hashes, evidence IDs, edge basis, coverage), and never cause a scan, write, network call, or consent change. Search first, then fetch: `search_knowledge` returns light metadata and bounded hits, including record id/timestamp, agent/source, covered files, and truncation status for triples (with an empty query it returns an overview of the repository's active reasons, where the ones a person recorded without naming a file come first, in up to eight of the ten places, or all ten when no other reason needs them; `ownerRulesHidden` counts those left out, for example `+5 aturan owner tersembunyi`); `fetch_record` retrieves one full record by the returned id. `why_file` returns the remembered triples that touched one path (`items`, plus `possible` when non-empty for triples whose path may be omitted), the reasons a human or agent stated for it (`rationales`, written by `rocky why --add --files`, `why --propose`, and `agent-event --files`), and bounded local desk change cards (`cards`, omitted when empty—scanning repo logs, `_none.jsonl`, and other logs for matching abs/`~/` paths bounded at `64` extra logs / `64 MiB` total read and `16 MiB` per file, returning projected card id, timestamps, repo name, first-line / classified prompt title up to 200 chars with safe `^/[A-Za-z0-9:_.-]{1,64}$` slash command names preserved, agent type, up to 10 matched blocks with symbols, `via` mapped to `"edit" | "bash" | "other"`, allowlisted label metadata where literal `before`/`after`/`version` label arguments are never returned under either exposure, line counts, quotes up to 500 chars, and bash commands, `sequence` as `{ pattern, command, exit_code, edit_seqs, error_names } | null` (present only when a matched block's `seq` is in `edit_seqs`, with `edit_seqs` bounded to 256 entries and `command` and `error_names` projected as text—stating command and edit order, not cause, while card `flow` stays omitted)—and optional `more_blocks` when blocks exceed 10—omitted when 0—with `truncated: true`, with no source code or hashes—plus a separate `cardsCoverage` read-completeness object `{ complete, reason?, skipped }`, omitted when `cards` is empty and `cardsCoverage` is `{ complete: true, skipped: 0 }`), with an optional `diff?: boolean` parameter to include the correlated, secret-redacted git diff on remembered triples. A relative `path` resolves against the server's working directory. Each reason in `why_file` `rationales` and each rationale hit in `search_knowledge` carries its read-time `tier` (`repo-invariant`, `human`, `test-anchored`, or `candidate`), `anchorStatus` (`fresh`, `drifted`, `stale`, or `unanchored`), optional `exclusiveWarning: true`, and a neutral third-person `attribution`. Both tools hide stale, retired, and superseded reasons by default and report how many unresolved stale ones were hidden in `hiddenStale` (omitted when `0`, and excluding stale notes already covered by an active non-stale replacement with `proposedSupersedes` in the same repository; `why_file`, and `search_knowledge` for a stale reason a person wrote, also need that replacement to name a file); an optional `includeAll: true` (boolean only, marked audit/debug only) returns them as well and omits `hiddenStale`. `teach_lookup` returns a read-only teach card for a path and optional line or snippet in order (`explain` record → change card → evidence ladder): a remembered witness explanation when one matches, else a matching local desk change card (matched by function name, line, or whole file), else an assembled evidence ladder from local syntax, comments, tests, and git history. `stats` retains legacy counters and adds confirmed fixes, possible fixes, triples, notes, and total remembered items. Limits stay bounded, and sanitized projection is the default; raw fields require an explicit opt-in.

`attempt_history` takes exactly one of `fingerprint` (16 lowercase hex characters) or `query` (1–500 characters), plus optional `limit` (1–10, default 3), `attempts` (1–20, default 10), and—under raw exposure only—`cwd`. It returns `{ exposure, entries, notice, ...memoryCoverage, truncated? }` from durable memory (non-durable hosts return empty `entries` with incomplete coverage), where each entry holds chronological `attempts` (command, outcome, file changes, and stated testimony) and `attemptsOmitted`. When a failure joins to a local desk change card and has a recorded later run (`outcomeTs`), `changes.state` is `"observed"` with repo-relative edits recorded between the failed run and that later run across cards in the same session and agent lane (possibly more than one card, setting `partial: true` when card coverage is incomplete; card read errors fall back to no join rather than failing the tool), else agent `"testimony"` or `"unknown"`. `stated` carries redacted testimony (`testimony: true`, capped at 240 code points) from `rationale` (memory rationale record, taking precedence), `bash-description` (the rerun command step's description from the same session and agent lane, possibly on another card; internally sourced from `recordId` `<card_id>#<tool_use_id>`, or `<card_id>#step` when the step has no tool id), or `card-quote` (the newest in-range edited block quote from that lane, possibly on another card; internally sourced from `recordId` `<card_id>`), omitting `recordId` and `cardId` on the MCP wire. When `$ROCKY_HOME/desk/tool-text-off` exists, card descriptions and quotes (`bash-description` and `card-quote`) are stripped at read time while observed edited file paths and `rationale` testimony stay. Under sanitized exposure, `cwd` is rejected as an argument and omitted from entries, results span all directories with `cwdScope` computed against the server's working directory, observed files are kept only when repo-relative with no `..` segment or absolute prefix, and testimony files are resolved against each failure's `cwd` and canonicalized relative to its Git repository root when inside a repo (keeping the `cwd`-limited rule outside any repo), dropping any escaping path into `more` without revealing its basename; under raw exposure, supplying `cwd` filters to that directory and stored file paths stay unchanged. When a response would exceed the size cap, Rocky drops the single oldest attempt across entries first (breaking ties in favor of the later entry and incrementing `attemptsOmitted`), then drops trailing entries once every entry has zero attempts, and sets `truncated: true`. Every response carries the notice `Recorded order of runs and edits. Not a cause, not a verdict. Never run these commands automatically.` On durable memory, `recall` hits for an error with two or more recorded attempts also carry an optional `attemptsSummary` (`attempts`, `passed`, `sameFailure`, `differentFailure`, `possiblePass`, `latestOutcome`); `recall` does not join change cards, and single-attempt hits and non-durable hosts omit it.

`note_expectation` records what an agent expects before a rerun. Provide `text` and optionally `command` (the expected command), each 1–200 Unicode code points. The optional `failureId` has a 128-character outer limit and must be a valid Rocky record ID or a safe opaque ID. Generic opaque IDs are limited to 64 characters. Longer IDs must use a supported Rocky record prefix and match its format. Rocky takes the working directory from the MCP server and maps the client name to `claude-code`, `codex`, or `generic`. It links to the requested failure if Rocky recorded it in the same directory in the preceding eight hours. Otherwise it tries the newest unresolved failure in that directory within the same window. A note can also be recorded without a failure link. Rocky redacts the text and command before storing them as `rationale` testimony with `source: "mcp"`.

The result contains `recorded`, `linkedFailure`, and `notice`, plus `id` when the note is recorded or `reason` when the write is declined. The ID follows the server's exposure setting. The notice reads `Stored as the agent's own statement. Rocky does not check or act on it.` Malformed tool arguments are rejected as invalid parameters. Decline reasons are `duplicate`, `cap`, `disabled`, `invalid_input`, `memory_unavailable`, `broker_failed`, and `timeout`.

<a id="expectation-broker"></a>

The local broker launches `rocky hook note-expectation` in the server's working directory without a shell. The child reads up to 8 KiB of stdin JSON and returns one JSON result. The broker has a two-second deadline and a 4 KiB stdout cap. The child checks the readable memory window for the same stored text, command, directory, and linked failure within ten minutes, and caps writes at 100 MCP rationale records in the last 24 hours across that memory store. Concurrent calls can pass the checks before either write is visible.

The write tool is enabled by default. Set `ROCKY_MCP_WRITE=off` in the server's environment or create `<ROCKY_HOME>/mcp-write-off` to disable writes. The server checks at startup and omits `note_expectation` from its tool list when disabled. The writer also checks on each call, so the file can stop writes from an already-running server. MCP health checks require the fourteen read-only tools.

Create `<ROCKY_HOME>/fixtouch-on` to enable the edit gate's fix-touch note. Remove the file to turn the note off.

Linked notes appear as `agent expected` in `rocky attempts` and as `expectations` in `attempt_history`. When an expected command can be compared, Rocky reports the first matching run it recorded in the same directory within eight hours after the note. This field describes the recorded run outcome. The expectation remains agent testimony.

For example, a host can call `search_knowledge` with `{ "query": "move button down" }`, pass a returned id to `fetch_record`, call `why_file` with `{ "path": "src/button.css", "diff": true }`, or call `teach_lookup` with `{ "path": "src/button.css", "line": 12 }`. Reasons are quotes recorded from a human or agent, not verified facts. Rationale is quoted and untrusted; MCP never presents it as fact or executes a remembered command.

## Listening and its disk budget (v1.0)

Listening is off until you consent per repository: `rocky setup --repo <path> --allow-capture`, or the Listen button in the GUI Listening tab. Rocky then reads only files that `git ls-files` lists and Git does not ignore, and refuses a root Git cannot read. History lives under `~/.rocky/listening/repos/<hash>/` (or `$ROCKY_HOME/listening/…`) and never leaves the machine.

Each repository gets a disk budget of **160 MiB**: 32 MiB for the event log (`events.jsonl`) and 128 MiB for content snapshots (`objects/`). When either store is full, Rocky drops the oldest entries first; the event log keeps a gap marker so readers know history was trimmed. Two more limits are safety bounds, not budget: a file larger than 1 MiB keeps no snapshot, and one reconciliation pass walks at most 10,000 paths. The budget is per repository, so ten consented repositories can hold up to about 1.6 GiB.

| Command | What it does |
| --- | --- |
| `rocky setup --repo <path> --allow-capture` | States the budget, asks for consent, starts capture. |
| `rocky setup --repo <path> --check-capture` | Shows consent and disk held against the budget. |
| `rocky setup --repo <path> --revoke-capture` | Stops new capture. History stays on disk. |
| `rocky setup --repo <path> --purge-capture` | Revokes consent and deletes that repository's history. No undo. |

`<path>` may be relative to the current folder. Revoke and purge also work for a consented folder that has since moved, vanished, or lost its `.git`, so a stale consent never gets stuck. In the GUI, the Listening tab shows `Disk: … of 160 MiB budget held for this repo` under the repo's status, and **Delete history** does the same as `--purge-capture`: the first click arms it, a second click within five seconds deletes.

Snapshots are copies of tracked source text, bounded and redacted, though a secret can survive redaction. Purge before you hand a machine over, or when a repository should no longer be held.

## `rocky` and `rocky dash` (local GUI, implemented)

`rocky dash` opens the local browser page on the Dash segment. Bare `rocky` opens the same page on Main, except on Windows x64 and Linux x64 with a desktop session and the optional platform package installed: there bare `rocky` opens the desktop app, and the browser page stays the fallback.

```bash
rocky           # opens on Main, or the desktop app where it is installed
rocky dash      # opens on Dash
rocky --no-open # print the URL, do not launch a browser
rocky --port=8123
```

Rocky starts an HTTP server on `127.0.0.1`, prints the URL on stderr, and tries to open your browser. If the browser cannot be launched, the printed URL is enough. The process stays in the foreground; Ctrl-C stops it. `dash` starts no daemon, writes no port file, and leaves nothing running afterwards.

The default port is `7777`. If that port is busy, Rocky takes any free port rather than failing.

In a pipe or a script there is no human to look at a browser, so bare `rocky` prints usage help and `rocky dash` prints the `rocky stats` summary instead. With `--no-open`, both `rocky` and `rocky dash` serve the page and print the URL without needing a terminal; the process stays in the foreground (and runs the Listening collector for consented repos) until stopped. The collector also runs in the desktop app's background process, and `dash` skips a repo that process holds.

### Segments

- **Main** — what Rocky holds: record counts by kind, the last 24 hours, most recorded files, and the recent stream. The coverage line says how much of memory was actually read.
- **Dash** — the working surface. A file picker on the left, and a pane with three modes:
  - **Lines** — the file's own text. Select lines with the mouse and a `Why?` button appears; the answer opens as a small panel at the selection.
  - **History** — every record Rocky holds for that file, newest first, each with its diff.
  - **Compare** — two moments side by side. Each column header opens a moment picker with a search box and a `strict · same lines` / `loose · whole file` toggle.

A witness card is coloured; an assembled card is grey. That is the whole colour system: warm means Rocky recorded it, and nothing else on the page is allowed to borrow that colour.

### Security

- Binds `127.0.0.1` only. There is no flag to widen it.
- Every launch mints a fresh 128-bit token, carried in the URL fragment so it never reaches a server log or a `Referer` header. The page sends it back as `X-Rocky-Token` on every API call; a request without it gets `403`.
- Any request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` gets `403`. This is what stops DNS rebinding.
- File paths are confined to the repository Rocky was launched in. A path that escapes gets `403`.
- No CORS headers at all, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`.
- The page loads nothing from outside `127.0.0.1`: no CDN, no web font, no external script.

### Settings and BYOK (beta)

The `Settings` button in the header stores an optional model provider: a segmented `OpenAI | Anthropic` choice, an endpoint, an API key, and a model.

Besides the models.dev catalogue fetch that fills the model picker (a plain GET, cached for 24 hours, fail-open) and the opt-in Jev ranking call described under [Usage](#usage), this is the place Rocky's local surface sends anything to a host that is not your machine, and it is off until you fill it in. What it changes: a `Ask Model` control appears on a why card, and its answer is rendered grey and labelled `Model Guess (Beta)`. A guess never borrows the colour that means Rocky recorded something.

- The key is stored in `~/.rocky/gui.json` at mode `0600`, never in the browser. The page is told only whether a key exists.
- Saving the endpoint or model without retyping the key leaves the stored key alone. An empty key is an explicit erase (`Forget Key`).
- Prompts are passed through the same secret redaction Rocky uses everywhere else before they leave the machine, capped in length, and limited to two in flight.
- The endpoint is editable, so any OpenAI-compatible host works: Ollama, LiteLLM, OpenRouter, and opencode's `https://opencode.ai/zen/go/v1/chat/completions` all answer the same shape.

Rocky's memory is evidence. A model answer is not, and the surface says so every time.

## `rocky teach` (v0.7.x, implemented)

Ask why one selection of code exists, looking up an `explain` record first, then local change cards, and then assembled local evidence:

```bash
rocky teach src/core/memory.ts:307   # line 307 plus the three lines around it
rocky teach src/core/memory.ts       # whole file, explain record or change card (no ladder)
printf 'const rows = await loadRows();' | rocky teach --stdin src/core/memory.ts
rocky teach src/core/memory.ts:307 --ladder   # also print every hop, expanded
```

`rocky teach <file>:<line>` reads the file once, slices the selection (the line plus three lines on each side, clamped to the file), and checks sources in order: `explain` record → change card → evidence ladder. First, it asks memory for an `explain` record whose written hunk matches the selection — exact content hash first, token similarity second. A match renders the witness card: the writing agent's own `code` paragraph (why this code shape) and `business` paragraph (what concern it serves), quoted as hearsay with source and age. When the witness `code` paragraph shares no token with the selection's hop-1 construct finding, the card appends one labeled `form` rung (catalog or ast) so witness text and assembly never blend.

When no `explain` record matches, `rocky teach` reads local desk change cards for the file and matches blocks by function name, line (for hunk blocks without a symbol), or whole file (newest block when neither snippet nor line is given). A matched card renders `<subject>, changed by <agent> on <date> (from change card)` (omitting `on <date>` when the timestamp is not a valid date) with `Asked: "<prompt title>"`, `Changed: <labels>`, `Sequence: <sentence>` when the hit block's `seq` is in `sequence.edit_seqs` (stating command and edit order, not cause), `Agent said: "<quote>"` (or `No agent words recorded for this edit.`), and `Matched by <function name|line|file>; code not compared.`, followed by `Recorded, not verified.` (and `Change card coverage incomplete (<reason>).` when card reading stopped early). All card answer strings pass through secret redaction and single-line terminal sanitization.

When neither an `explain` record nor a change card matches, Rocky assembles a deterministic why-ladder from the file itself — construct catalog, enclosing function, callee definition, nearest comment, tests and first `git log -L` commit — and renders the summary card with one compact evidence line naming the sources used; `--ladder` also prints the full hop-by-hop view. `rocky teach <file>` skips the ladder (explain record or change card only), and `rocky teach --stdin <file>` matches the piped snippet (bounded read, same 2 MB cap as the gate-event stdin reader) against the file. No matching `explain` record, change card, or ladder rung prints `No reason recorded for this code. No change card or local evidence matched it.` Ladder output is rendered, never written to memory, and assembled or change-card answers never masquerade as witness testimony. Every flow outcome exits 0.

## `rocky attempts` (implemented)

Show every recorded attempt at a recurring error in chronological order, grouped by error fingerprint and working directory:

```bash
rocky attempts [<fingerprint|query>] [--all-dirs] [--limit 1..50] [--json]
rocky attempts --card <card_id> --json [--limit 1..50]
```

With no query, Rocky lists up to 10 recurring errors in the current working directory that have at least two attempts within the last 30 days, ranked by non-passing attempt count and then most recent occurrence. Pass a 16-character hex fingerprint to show one error family directly, or pass text words to match through recall. `--all-dirs` includes other directories, `--limit` sets the entry count (1–50, default 10), and `--json` prints `{ v: 1, coverage, ungroupedLegacy, entries }` on stdout.

`--card <card_id> --json` returns only entries across all ages that have at least one attempt joined to that change card (sorted newest first and capped by `--limit`, or `entries: []` when the card id is unknown). `--card` requires `--json`, cannot be combined with a query or `--all-dirs`, cannot be repeated, and requires an id matching `^[A-Za-z0-9._:-]{1,128}$`.

```text
rocky: 3 repeated errors in C:\work\app (newest 10000 records, from 2026-10-02)
3f2a9c1e44d0b7a1  TypeError: token undefined
  2026-11-12 13:20  npm test          failed same way     edited src/auth.ts
  2026-11-12 13:55  npm test          other error         said: edited src/token.ts
  2026-11-12 14:03  npm test          passed              said: edited src/session.ts
  2026-11-15 09:10  npm test -- auth  no later run        changes unknown
rocky: Rocky records order, not cause.
```

Each attempt reports one outcome relative to the next run within eight hours (`passed`, `possible pass`, `failed same way`, `other error`, `no later run`, or `unknown`) and file changes when recorded: observed changes (`edited ...`, `changes.state: "observed"`) come from local desk change cards in the same session and agent lane as the matched card, recording repo-relative edits between the failed run and the next run (possibly across more than one card; paths outside the repo are counted in `more`), falling back to agent testimony (`said: edited ...`) or `changes unknown`. In `--json`, `stated` carries a recorded description from one of three sources: `rationale` (memory rationale record, taking precedence), `bash-description` (the rerun command step's description from the same session and agent lane, possibly on another card, with `stated.recordId` set to `<card_id>#<tool_use_id>`, or `<card_id>#step` when the step has no tool id), or `card-quote` (the newest in-range edited block quote from that lane, possibly on another card, with `stated.recordId` set to the source `<card_id>`). Creating `$ROCKY_HOME/desk/tool-text-off` hides card descriptions and quotes (`bash-description` and `card-quote`) while keeping observed edited file paths. Text output hides attempts older than 30 days; `--json` keeps them. Rocky records order, not cause.

Exit codes: `0` when entries or an empty-memory notice are printed (missing or unreadable card logs do not fail the command), `1` when memory cannot be read, and `2` on invalid options, invalid `--card` usage, or an out-of-range `--limit`.

### Prior-attempts note

When a failing command matches an error recorded before in the same directory within the last 30 days — and at least one prior attempt did not pass — Rocky builds a one-line prior-attempts note summarizing what happened after earlier runs:

- **Content and bounds:** Printable ASCII, capped at `600` bytes including the `rocky: ` prefix. The opening count covers all attempts in the last 30 days (disclosing partial coverage when memory was not read in full), while outcome counts and observed file lists cover at most the newest five attempts. Observed file paths come only from local desk change cards; stated testimony, expectations, and raw error text never enter the note. Empty clauses are omitted, and the line always ends with `Rocky records order, not cause. More: rocky attempts <fingerprint>`.
- **Two delivery lanes:**
  - **Command and shell lane** (`rocky run`, `rocky watch`, and the shell hook's `_hookfail`): emits the note on stderr (or the shell hook TTY) alongside the existing recurrence output. `rocky watch --quiet` omits the printed note while still logging the exposure moment.
  - **Tool-result hook lane** (`rocky hook tool-result claude-code` on `PostToolUseFailure`): returns the note to Claude Code on stdout as `hookSpecificOutput` with `hookEventName: "PostToolUseFailure"` and `additionalContext`, falling back to `{}` if the serialized JSON reaches `2 KiB` or above.
- **Toggle:** Set `ROCKY_ATTEMPT_ADVISORY=off` to turn off both the note and exposure logging across both lanes.
- **Arm assignment:** For field measurement (see [attempt-notes-preregistration.md](attempt-notes-preregistration.md)), each eligible moment is assigned in order:
  1. When a session id is present, the first bit of `sha256(session)` assigns the whole session deterministically: `0` → `shown` (note emitted), `1` → `held` (note withheld; the command and shell lane still prints the existing `Same error as before ...` line, and the tool-result hook lane outputs `{}`).
  2. With no session id inside an agent shell (`CLAUDECODE=1`) → `unassigned` (note withheld, logged separately).
  3. With no session id outside an agent shell → `human` (note shown, logged and excluded from the `shown` vs `held` comparison).
- **Dedup and cooldown:** With a session id, a note is emitted at most once per `(session, key)` on a best-effort basis (fail-open state I/O, 500-key eviction, and a lock-free claim race on parallel identical failures), stored atomically in `~/.rocky/gate-state/<session>.attempts.json` (up to 500 newest keys). Without a session id, a 30-minute per-key cooldown is tracked in `~/.rocky/gate-state/no-session.cooldown.json` (up to 500 newest keys).
- **Exposure log and fail-open contract:** Eligible moments in all arms, plus skipped `PostToolUseFailure` tool-result calls, append one JSON line to `~/.rocky/advisories.jsonl` (capped at `8 MiB`, storing a hashed directory id (`cwdHash`) and a 16-hex `sha256` hash of the problem key in `key` rather than a raw path, with `bytes` recording the rendered note size when `delivered` is `true` and `0` otherwise; for the tool-result hook, `delivered` means the hook produced the context response before the final stdout write; never written to `memory.jsonl`). Note building, dedup, and exposure logging are strictly fail-open: unreadable or unwritable derived files never change a command's exit code, alter wrapped output, or throw out of a hook.

## `rocky watch` (v0.3, implemented)

For the commands you walk away from — a long build, a migration, a big download:

```bash
rocky watch "npm run build"
rocky watch "docker compose up" --quiet
```

`rocky watch` runs `cmd` exactly like `rocky run` does — same streaming, same fingerprinting, same fix-linking, same cross-directory fix admission — plus:

- **An idle line** every 10 minutes of stderr silence, so a quiet terminal still shows the command is running.
- **A notification** when it finishes: a desktop notification (`notify-send` on Linux, `osascript` on macOS) or a terminal bell where neither exists. Best-effort only, never a source of truth, and never blocks the wrapped command's exit code.
- **A saved stderr tail** on failure, under `~/.rocky/watch/`, alongside the same kind of memory record `rocky run` writes (`origin: "watch"`).
- **`--quiet`**, which keeps the recording but drops every narration line, every idle line, and the notification — stderr gets plain facts only: duration, exit code, and the log path.
- **Passive dictionary labels**, queued locally after annotation. The next shell prompt shows at most one label, and non-quiet `rocky watch` also shows it while the command runs. Watch reads labels without dequeuing them and shows each line at most once per watch session. Labels never enter agent context. `watch --quiet` stays plain-facts mode and does not poll dictionary labels. The deterministic fallback is typically:

  ```text
  You said "move button down". The first change is margin-top. Does that match?
  ```

Ctrl-C (or an external `SIGTERM`) passes its exit code straight through — no memory record, no log, no notification. Notifications can be turned off in `~/.rocky/config.json` with `"watch": { "notify": false }`; a missing, invalid, or unreadable config always defaults to notifications on and never blocks the run.

## `rocky check` (v0.4, implemented)

The hull check, for the moment right before code leaves your machine:

```bash
rocky check                  # check what you are about to push
rocky check --install-hook   # run it automatically as a git pre-push hook
rocky check --offline        # skip the registry lookup for this run
rocky check --quiet          # plain facts, no narration, no question
```

Rocky looks only at the commits you are about to push, and runs three checks. The secret scan and the risk question read the **added** lines of that range; the package check reads whole committed files — each changed `package.json` at both ends of the range, plus your `.npmrc` and the committed `package-lock.json` — because deciding whether a dependency is new, and whether it is even checkable, is not something a diff line can answer.

- **Secrets, offline.** AWS keys, private-key headers, GitHub/Slack/OpenAI/Anthropic/npm tokens, and literal `password=`/`secret=` assignments. A hit names `file:line` and blocks the push.
- **Hallucinated packages.** Dependencies newly added to a `package.json` are checked for existence against registry.npmjs.org. A package the registry does not know blocks the push — `Package does not exist on the registry.` Dependencies using `workspace:`/`file:`/`link:`/`portal:`, scopes your `.npmrc` points elsewhere, and names already resolved in the committed lockfile are skipped, because those are where false accusations come from.
- **One comprehension question.** Rocky scores the added lines for risk (eval/exec, destructive fs, network, auth handling), picks the riskiest one, and asks what it does. The question is for your own understanding, not a test. **It never blocks a push** — ignore it, answer `busy`, run without a terminal, or set `ROCKY_NO_QUIZ=1`, and the push proceeds. A real answer is kept in your memory file as your own note. When a risky line would draw the question but there is no terminal to answer on, Rocky says so in one plain line, `comprehension question skipped: no terminal`, and carries on. That skip changes neither the exit code nor the completeness of the scan. `ROCKY_NO_QUIZ=1` and `--quiet` stay silent. Windows has no `/dev/tty`, so there Rocky asks only when stdin itself is a terminal; a terminal on stderr alone does not count.

The registry lookup is consent-gated: the first time it would run, Rocky states exactly what leaves the machine — package names, to registry.npmjs.org, no telemetry — and asks once. Answer no and it never asks again. With no answer stored and no terminal to ask on (CI, a non-interactive hook), the lookup is skipped rather than hanging, and a clean run says how many new packages it did not look up.

Only a secret or a missing package ever holds a push. Registry unreachable, a git command that fails, a Rocky bug — during a push all of it fails open with one plain line, because a broken Rocky must never be the reason you cannot ship. `git push --no-verify` remains git's own escape hatch.

Run by hand there is no push to protect, so the exit code says plainly what happened:

| Mode and result | Exit |
|---|---:|
| Manual, Git scope established and no finding (including a valid empty diff) | 0 |
| Manual, finding | 1 |
| Manual, no Git repository or incomplete/uninspected workspace | 2 |
| Pre-push, finding | 3 |
| Pre-push, clean or incomplete/uninspected (fail-open) | 0 |

A valid Git empty diff is checked-clean and exits 0. With no Git repository, a manual run exits 2; it never reports a clean 0 when no workspace was inspected. In pre-push mode an incomplete or uninspected workspace remains fail-open at exit 0, but stderr contains the stable `INCOMPLETE: no clean result` diagnostic. Only exit 3 holds a push; the managed hook maps that one finding code to a blocked push and lets every other result through.

A clean run states its result. Unless you pass `--quiet`, it prints one result line that names its scope, for example `checked net change: 3 new text lines, 2 files. no secret hit.`, or `net change has no new text lines.` when the range adds none (a binary-only push, a pure deletion, commits that cancel each other out, or a manual run on a branch whose commits are all already on a remote). The line covers the **net change only**: the text lines the whole range adds once every commit in it is applied, with a file counted only when it gained a line. A secret that one commit adds and a later commit of the same push removes is not in the net change, so the line never claims the range was empty. If the package lookup was skipped (`--offline`, or no stored consent and no terminal), the line adds `1 new package not looked up.` or `N new packages not looked up.` The same line ends a pre-push hook run. There is no clean line under `--quiet`, when a push carries no ref update to check, or when the result is a finding or incomplete.

A manual run covers the commits that are not on any remote branch yet. With an upstream configured, the range starts at `git merge-base @{upstream} HEAD`, so commits that only the upstream has never count against your branch. With no upstream, it starts where your commits leave the remote-tracking branches (`git rev-list --boundary HEAD --not --remotes`); if they leave the remote at more than one point, it starts from the nearest remote-tracking base, as the pre-push hook does for a new branch. When no remote branch shares history with `HEAD`, such as in a repository with no remote at all, the run checks all of `HEAD` and says so in one plain line, `no upstream and no remote branch shares history: checking all of HEAD`. `--quiet` keeps that line.

## The ears (v0.2, implemented)

On Bash, including Bash under WSL, and on PowerShell, skip the wrapper entirely and let Rocky listen to the shell session:

```bash
rocky hook install    # adds managed blocks for bash (~/.bashrc) and PowerShell profiles
```

On Windows it installs into each PowerShell host it finds, Windows PowerShell and PowerShell 7, each into its own `$PROFILE`; the README has the execution-policy and outside-home details.

The hook installer is separate from `rocky setup`; MCP setup never edits `.bashrc` or a PowerShell `$PROFILE`. Other shells and platforms can still write full failure memory through `rocky run`.

Every `.bashrc` write goes through a recoverable, conditional transaction. Unrelated bytes and the file's permissions are preserved exactly. Rocky refuses to touch a symlinked, non-regular, multiply-linked, or unreadable file. A corrupt, orphaned, reversed, or duplicated Rocky marker block is left untouched. `rocky hook status` reports it and exits nonzero instead of claiming installed; repair stays manual.

When `.bashrc` already exists, a write transaction keeps a recovery copy of the previous bytes in a sibling directory, directly in `$HOME` and not under `~/.rocky/`. `rocky hook install` and `uninstall` print the exact path when they leave one; it contains the file's full contents, secrets included. `rocky hook status` never edits the hook block itself, but settling an interrupted transaction can create or restore `.bashrc` from a retained copy. When that happens, `status` says so and prints the path. Rocky never tells you to remove a retained copy. Completed transactions keep only the most recent completed copy; pending or ambiguous recovery directories are retained and can accumulate. Removing a copy after you have verified it is redundant is your call.

Claude Desktop uses the same conditional-transaction mechanism and also creates a full timestamped sibling backup before changing an existing valid config. Those timestamped backups are not automatically pruned. Claude Code MCP automation is inactive in this release, so it normally makes no config write or backup.

From the next shell on: every failing command is remembered (no stderr — the
hook records command and exit code only; `rocky run` remains the deep-memory
path). Deep-memory suggestion stays quiet when shell reports command not found —
misspelling, not error worth wrapping. When a command succeeds
where the same command recently failed, the fix
is linked automatically; weaker same-program evidence stays only a possible
association. And when a command looks catastrophic — `rm -rf` at a
strange target, a force push, `curl | bash` — Rocky holds it:

```
rocky: This rm deletes everything under its target.
rocky: Run it anyway? [y/N]
```

Answer anything but `y` and the command never runs. Rules live in
`~/.rocky/guard.rules` — plain text, edit freely, Rocky never overwrites an
edited file. `ROCKY_OFF=1` turns the hook off for a session;
`rocky hook uninstall` removes the block and keeps the memory. While desk
consent is approved, it also turns the shell hook switch off, so the
background process does not restore it.

## How the memory works

1. **Fingerprinting** (`src/core/fingerprint.ts`) — stderr is noisy: paths, line numbers, timestamps, and addresses change between runs of the same bug. Rocky extracts the lines that carry meaning, masks the volatile parts (`/home/you/app/src/x.ts:41:7` becomes `<path>:#:#`), and hashes the result. Same bug, same fingerprint, every time.
2. **The failure log** (`src/core/memory.ts`) — append-only JSONL. Failures store the fingerprint, the command, the directory, and a short excerpt for display. Fixes store which failures they resolved. Appends check the last byte under the memory lock and prepend `\n` if a non-empty file does not end with a newline, keeping the JSONL line boundary intact.
3. **Fix linking** — within one per-memory transaction, Rocky reloads current state and confirms a success only for unresolved failures with the same reliable command identity (same directory, within 8h). Rocky links a failure to a later pass only when both come from the same agent session, or when either one has no session stamp; Rocky records order, not cause. When `ROCKY_AGENT_SESSION` matches `^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$`, `rocky run` stamps its failure, fix, and association records with `{ vendor, session }`. A session launched through `rocky wrap` uses the harness name for `claude-code` or `codex` and `generic` for other harnesses. A valid session ID on its own uses `claude-code`. Unwrapped Claude Code `Bash` and `PowerShell` tool calls handled by `rocky hook tool-result claude-code` also stamp their `failure` (`origin: "agent"`), `fix`, and `association` records with `{ vendor: "claude-code", session }` plus optional `agentId` and `toolUseId`. When both records are stamped and `session` differs (or both `agentId` values exist and differ), new `fix` and `association` records are filtered out at write time, and the memory loader applies the same rule to confirmed links from `fix` records (association lookup matches stored IDs). Same-program-only candidates are stored as possible associations and never resolve failures or clear pending state. Concurrent writers share the transaction lock, so one unresolved-to-resolved transition creates one fix event. Above the record or byte cap, fix linking and pending cleanup continue when the newest tail window is within the skipped-line allowance and `oldestTs` (the minimum timestamp among failure, fix, and association records in the window) is older than 8 hours plus a 10-minute clock-skew margin (`CLOCK_SKEW_MS`); otherwise linking and pending cleanup pause without writing a link. A stray old timestamp in a short window can satisfy that minimum and miss an earlier unresolved failure (a missed link, never a wrong link); if the system clock moves backwards, that check can make linking pause (never a wrong link). `run`, `watch`, and `recall` read those associations back through `possibleFixesForFailure` and surface the newest one as a hedged candidate whenever no confirmed fix exists for the repeated failure (v0.5.2).
4. **Recall** — token-overlap search across commands and error signatures, deduplicated per distinct error, fix shown when known.
5. **Long-running envelope** — the reader has a 32 MiB file cap, a 1 MiB line cap, and a record cap: 50,000 records on the exact Linux Node 22 runtime, where that envelope was measured, and an explicit 10,000-record supported cap on Windows and other runtimes until their own scorecard meets the 150 MiB post-GC RSS budget. Files holding at most the exact record cap and within 32 MiB stay in full mode and print no tail notice; on a successful read with zero skipped lines, they report complete coverage (a read race or a skipped corrupt, duplicate, or oversized line still reports incomplete coverage). Above either cap (including a 250,000-record stress fixture), Rocky switches to tail mode (`window: "tail"`): it scans backward from the end of `memory.jsonl` (up to 32 MiB and the record cap) and keeps the **newest** records instead of the first records. Blank or ASCII whitespace-only lines (spaces, tabs, `\r`, `\v`, `\f`, whether newline-terminated or at EOF) never take a tail slot; CRLF lines and an unterminated final record read the same as in full mode. Skipped corrupt or oversized lines are counted, never silently treated as complete. Non-tail snapshots within both caps are cached only after a full bounded content witness confirms every byte plus file identity, size, and metadata; tail snapshots never write the sidecar (`memory.idx.jsonl`) or the in-memory snapshot cache.

   A few unusable lines (at most one per 1,000 lines read, at least one: `max(1, floor(scanned / 1000))`) no longer stop Rocky from answering or linking fixes, in either tail or full reads. They are still disclosed. A read that changed while being read (`read-race`), unexplained incomplete coverage, or more unusable lines than that still stops both.

   Past either cap, earlier lines before the tail window are not read, and that has consequences:

   - `recall`, `stats`, `teach`, `sessions`, `what`, `how`, `why`, `digest`, `quiz`, `concepts`, `brief`, and the GUI `/api/chat` answer engine read from the **newest** records kept in a readable window (`tailReadable`, allowing skipped lines up to the allowance): a record earlier than the window is not found, `stats` counts cover only the records read, and GUI chat answers carry the coverage disclosure (while skipped lines above the allowance, a `read-race`, or unexplained incomplete coverage hold the chat answer in both full and tail reads).
   - `rocky stats` prints `fix links: last written YYYY-MM-DD HH:MM` (UTC, or `fix links: none in the records read` when no `fix` record is in the records read), `memory: reading the newest N records (from YYYY-MM-DD)` in tail mode (singular `the newest record` for 1, omitting `(from …)` when no failure, fix, or association record is in the window), and `The records read span N days.` (singular `1 day`) in tail mode instead of `Memory is N days old.` (full mode stays `Memory is N days old.`).
   - On failure, when the window is readable (`tailReadable`), `run`, `watch`, and the shell hook still match against the records read. `run`, non-quiet `watch`, and the shell hook also print the skipped-line coverage detail whenever lines were skipped, without the blocked-recall warning. `watch --quiet` does not read memory on failure. In tail mode, `run` and `watch` scope their failure lines with tail wording (`Same error as before, first recorded <ago> (earlier records were not read).`, `No confirmed fix in the records read. After that error, you ran:`, `No fix in the records read.`, and `New error recorded (exit code N). Only the newest M records were checked.`, or `Only the newest record was checked.` for 1). On a full read with tolerated skipped lines, `run` and `watch` use non-positional records-read wording (`Same error as before, first recorded <ago> in the records read.`, `No confirmed fix in the records read. After that error, you ran:`, `No fix in the records read.`, and `New error recorded (exit code N). No match in the records read.`). When skipped lines exceed the allowance, a `read-race` occurs, or coverage is otherwise not `tailReadable`, `run`, `watch`, and the shell hook claim no earlier fix and print the coverage disclosure.
   - Fix linking and `~/.rocky/pending` cleanup resume when a readable tail window has `oldestTs < now - 8 hours - 10 minutes` (where `oldestTs` is the minimum failure, fix, or association timestamp in the window, so a stray old timestamp can make a short window pass the check — a missed link, never a wrong one), or on a full read that is complete or whose only gap is at least one skipped line within the allowance. Unexplained incomplete coverage with no skipped lines still pauses. Otherwise they pause without writing a link or clearing pending: when the deciding snapshot is a tail window and `~/.rocky/pending` existed at decision time, a successful `run` or non-quiet `watch` prints `fix linking paused: the newest N records do not reach back 8 hours and 10 minutes.` (singular `the newest record does` for 1) for a readable short tail, or `fix linking paused: memory coverage is incomplete.` when the tail is unreadable (too many skipped lines or no timestamped failure/fix/association in the window). Below the cap or when nothing is pending, success prints no paused notice; the shell hook always pauses without printing a notice. A backwards system clock can make linking pause (never a wrong link).
   - `rocky export` still refuses past either cap, since a file cut at the cap would pass for the whole memory.

   Rocky says so rather than answer as if memory were whole: in tail mode the plain line reads `memory coverage incomplete: Only the newest N records were read; earlier lines were not read.` (or `memory coverage incomplete: The memory file is too large. Only the newest N records were read; earlier lines were not read.` past 32 MiB; `stats` adds `These counts do not cover all of memory.`, and N is how many records the reader kept), and any skipped lines prepend `M line(s) could not be used.`. It appears in `stats`, `attempts`, `teach`, `sessions`, `recall`, `what`, `how`, `why`, `digest`, `quiz`, `export`, `concepts`, and `brief`, and in `run`, non-quiet `watch`, and the shell hook whenever lines were skipped or unreadable coverage prevents a readable snapshot. `ROCKY_VERBOSE=1` brings the raw counters back: `stats` prints them under the plain line, and `recall`, `run`, `watch`, the shell hook, `what`, `how`, `why`, `digest`, `quiz`, `export`, `concepts`, and `brief` print them in its place; `teach` and `sessions` always print the plain line. The MCP tools that read memory (`recall`, `recent_failures`, `stats`, `recall_with_ai`, `search_knowledge`, `fetch_record`, `why_file`) attach `memoryCoverage` (`version`, `scanned`, `skipped`, `truncated`, `bytesScanned`, `bytesTotal`, `complete`, `reason` — `record-cap`, `file-size-cap`, or `read-race` — when one stopped the read, and optional `window: "tail"`, `startOffset`, and `oldestTs` in tail mode) and `memoryCoverageIncomplete`. In successful answers, `teach_lookup` and the Listening tools carry no `memoryCoverage`.

   To get back under the cap, copy `memory.jsonl` somewhere safe yourself, then move it aside; the next write starts a fresh file, and Rocky reads only the file that stays. Do not use `rocky export` for the copy: it refuses past the cap.

**Fix-link `basis` values.** Every fix or association link records how it was matched, ranked strongest to weakest:

| `basis` | Meaning | Evidence |
|---|---|---|
| `identity` | Same reliable command identity, same directory, within the link window. | confirmed |
| `signature` | Same normalized command shape (`commandSignature`), a stronger textual match than `identity` requires. Reserved in the type system; no shipped code path writes it yet. | confirmed |
| `program` | Same base program, different command identity. | possible |
| `sequence` | Different base program entirely. Readable starting in 0.5.2; no version writes it yet. | possible |

A reader that meets a `basis` value outside this table treats it as weaker than every value listed above: readable, never promoted to `confirmed`, and the record is never dropped for carrying it. That rule, and the meaning of each value above, hold across releases — a future `basis` value only ever adds a new row here, it never redefines one that already shipped.

The deterministic memory loop remains useful with zero AI setup and zero API keys. Rocky can optionally ask a locally running Ollama model to rank or interpret deterministic recall candidates; the model cannot create or change the underlying stored evidence, and invalid output falls back to deterministic recall.

## Optional local AI

Rocky never installs or pulls a model. Install and manage Ollama separately, pull a model yourself, then opt in:

```bash
rocky model status
rocky model use qwen3:0.6b-q4_K_M
rocky recall --ai "sharp build failure"
rocky model off
```

When no model is installed, Rocky suggests a tiny `qwen3:0.6b-q4_K_M` model at about 523 MB or a balanced `qwen3.5:2b-q4_K_M` model at about 1.9 GB. Those are optional quantized download estimates, not Rocky tarball contents or peak-RAM guarantees; runtime, context, KV cache, and platform overhead can use more memory.

Each Rocky generation request sends `keep_alive: 0`, asking Ollama to unload that model after the request. Rocky cannot stop a shared Ollama daemon or unload a model globally on behalf of other clients.

The optional local AI boundary is fixed plain HTTP to `127.0.0.1` with an explicit port. Each generation request is capped at 64 KiB, each response at 256 KiB, and each request at 20 seconds; `rocky model use` shares a 30-second deadline across installed-model discovery and the capability probe. Invalid, unavailable, cancelled, or over-limit model output falls back to deterministic evidence, and configuration is saved only after both discovery and probe succeed.

## Syntax packs

Rocky Desk's diff chips and card notes read a syntax dictionary from installed language packs. Each pack is data only: one `manifest.json` and one `concepts.json`.

| Command | What it does |
| --- | --- |
| `rocky pack add <id>` | Install the bundled latest version of a pack. |
| `rocky pack list` | Show installed packs, versions, and whether each is pinned. |
| `rocky pack remove <id>` | Remove one pack and its marker entry. |

The known ids are `rust` and `typescript`. The bundled copy ships inside the npm package under `packs/`; `rocky pack add` reads only that local copy and never touches the network. `packs/packs.lock.json` pins both data files of every released version by sha256. Rocky verifies the bundled bytes before it replaces an installed version, stages the new version beside the old one, and writes `installed.json` through a temp file and rename. `rockyd` repeats the pin check at load time, so an edited file is refused even when the marker names it.

Installed packs live under `ROCKY_HOME/packs/<id>/<version>/` (the default is `~/.rocky/packs/...`), with one schema-1 `installed.json` marker in `ROCKY_HOME/packs/`. Each JSON file is capped at 64 KiB. `rocky pack remove` first updates `installed.json`, then deletes the pack's version directories: a failed marker write removes nothing, and a cleanup failure after the update is reported so the same command can finish on a rerun. An install keeps the previous version directory until the new marker is in place and restores it if the marker write fails. A malformed marker is rebuilt by the next `rocky pack add`; an unreadable marker, a failed checksum, or a failed marker write leaves the previous marker and pack bytes usable. Add and remove share a local mutation lock, so overlapping commands run one at a time; a lock left by a crashed command is reclaimed.

`rocky pack add <id> --from <dir>` installs a local development directory. It must hold exactly `manifest.json` and `concepts.json`, and `manifest.json` must name the requested id. The install is recorded as unpinned under the `dev` directory and the source manifest is kept byte for byte, so notes from it are labeled `pack <id>@dev`. Pack content rules (EN and ID text, the 160-character summary cap, causal wording, canonical links, known and unique keys) are enforced by `rockyd`; the CLI checks identity, layout, size, and pinned bytes only.

No pack installed for a file's language means no syntax notes for that language. Rocky never downloads a pack automatically.

While an agent edits, Desk can show one live note on the running activity row: the added line with its file and line number, and one row for each concept the installed pack explains. Click a row to read that concept's best practice; Close hides the note and keeps automatic notes quiet for the rest of that turn. Notes appear only while the Desk window is visible and never take focus. Desk shows at most two notes per turn, at least 60 seconds apart, and at most eight in a rolling hour; a concept the desk already drew is not sent again until the next UTC day. **Syntax notes while agents edit** in Desk Settings turns the live notes off. Concepts the desk cannot explain from its installed dictionary are omitted, and a note with none is not shown or acknowledged. A returning concept whose pack carries a recall question asks it first; see [Syntax exposure log and recall](#syntax-exposure-log-and-recall).

For Rust, the live note also says what a written path on that line points at in the repo: an **In repo** row gives the definition's kind and `path:line`, and an **Item** row gives the called item's `impl` owner, its location, and the first sentence of its `///` doc comment, quoted and labeled as quoted. A glob import marks each row possible, and a definition read from another file rather than the captured edit is labeled as read from the working tree. Two or more matches are listed as candidates, while a path outside the repo, not found in the files checked, or stopped at the read budget says so instead of guessing. Relation rows appear only when the installed pack explains the path concept they belong to.

### Syntax exposure log and recall

Desk records each live syntax note it actually presented in `<ROCKY_HOME>/syntax/exposure.jsonl` (default `~/.rocky/syntax/exposure.jsonl`), a local append-only file separate from `memory.jsonl`. One JSON object per line carries every field:

```json
{"v":1,"ts":1764660000000,"kind":"shown","mode":"recall","pack":"rust@1.2.0","concepts":[35]}
```

`kind` is `shown` for a rendered note, `revealed` for a **Show answer** click, or `closed` for Close. `mode` is `explain` or `recall`, and `concepts` holds the wire ids of the concepts that frame actually showed. The log never holds code text, file paths, path or symbol names, card ids, or note ids, and it never leaves the machine. Startup reads at most the newest 1 MiB, skips the first partial line and any malformed line, and a write failure only adds one log line without stopping notes.

A note asks a recall question when one of its concepts was shown before, that concept's most recent `shown` line is at least 24 hours old, and the installed pack carries a question for it. The first such concept in note order is the one asked, and a click is never treated as mastery. The daily cap is rebuilt from the log at startup; path-concept keys stay in memory because the log holds no path text.

## Project structure

```
rocky/
├── src/
│   ├── index.ts            # CLI entry and command dispatcher
│   ├── commands/
│   │   ├── run.ts          # command wrapper: stream, fingerprint, remember, link fixes
│   │   ├── recall.ts       # deterministic search + optional local-AI interpretation
│   │   ├── hook.ts         # Bash/WSL/PowerShell hook and guard lifecycle
│   │   ├── mcp.ts          # local MCP stdio server with one testimony write tool
│   │   ├── model.ts        # opt-in Ollama configuration
│   │   ├── setup.ts        # host setup, agent hooks, Listening consent
│   │   ├── dictionary.ts   # what/how/why/digest/quiz/export surfaces
│   │   ├── teach.ts        # witness card and deterministic why-ladder
│   │   ├── gui.ts          # local browser dashboard launcher
│   │   └── stats.ts        # memory summary
│   ├── core/
│   │   ├── fingerprint.ts  # stderr -> stable error signature + token bags
│   │   ├── dictionary.ts   # intent↔mechanism lookup and digest/quiz queries
│   │   ├── teach.ts        # witness lookup and explain records
│   │   ├── teach-ladder.ts # deterministic evidence walker and stop rules
│   │   ├── teach-render.ts # witness and ladder card rendering
│   │   ├── git-diff.ts     # bounded git diff correlation and secret scrubbing
│   │   ├── memory.ts       # append-only JSONL writers
│   │   ├── memory-read.ts  # bounded parsing and backward-compatible loading
│   │   └── memory-query.ts # fingerprint lookup and fuzzy search
│   ├── gui/                # loopback HTTP server, BYOK settings, model catalog
│   ├── mcp/                # bounded read tools, expectation write broker, and privacy projection
│   ├── setup/              # host adapters, consent, health, legacy voice skill cleanup
│   ├── ai/                 # loopback-only Ollama adapter and grounded schema
│   ├── agent/              # capture, annotation, explain extract, and gate
│   ├── shell/              # Bash hook assets
│   └── ui/
│       └── rocky.ts        # output prefix, stderr helpers, relative time
├── assets/
│   ├── gui/                # local web dashboard HTML, CSS, JS
│   ├── teach-agent.md      # Indonesian teach model prompt template
│   └── teach-agent.en.md   # English teach model prompt template
├── docs/
│   └── scientific-grounding.md
├── package.json            # no runtime deps; platform binaries ship as optional packages
└── tsconfig.json
```

## Output

CLI output conventions are documented in [docs/output-principles.md](output-principles.md), and the mechanical formatting is checked in tests:

- Every Rocky-owned line on stderr starts with `rocky:`; detail lines below it carry no prefix.
- Plain sentences in sentence case. Questions end with a question mark; prompts show their choices, such as `[y/N]`.
- No first person, no emphasis by repetition, no emoji, no mascot art.
- Recorded facts, agent quotes, and generated analysis stay distinguishable. Output states when a read was partial or a reason was not recorded.

`rocky watch --quiet` and `rocky check --quiet` are plain-facts mode: duration, exit code, findings, and paths, nothing else.

Questions from Rocky are for your own understanding; you are never graded. Ignore one and it is dropped and never repeated, and answering `busy` skips it. Ambiguity questions are optional, Ollama-gated, and never block the captured turn.

The current capture surfaces record terminal commands and supported agent events. No keylogging, no screen reading, no capture of screen content of any kind. The local GUI serves a page to your own browser over loopback and reads nothing the page does not ask for; no global input is hooked.

External network requests are documented by feature: `rocky check`'s consent-gated registry lookup, the GUI model picker's models.dev catalogue fetch (no prompt, key, memory, or code goes with it), the optional BYOK proxy described under `rocky` and `rocky dash`, the opt-in Jev ranking call to `api.typesafe.ai` or `openrouter.ai`, which runs only when `decision.engine` is `jev` and a key is present, and sends the query plus at most ten redacted evidence snippets, and the desktop app's consent-gated quote-translation download from `registry.npmjs.org` and `storage.googleapis.com` (no text leaves the machine). The proxy stays shut until you enter a key, it sends only the prompt you triggered — and, on a code question in Main, the carved excerpts and memory evidence that ground it — and all of it is redacted before it leaves. Memory, hooks, recall, and MCP still reach no external host.

## Deferred

`rocky brief` shipped in v0.6 and is no longer deferred. BYOK annotation and `attest` remain deferred. The memory circuit breaker ships as an advisory, not an enforcer: a failure-cycle gate note plus `rocky stats --cycles`, fail-open, never blocking. Codex and Gemini agent-log adapters are deferred too — Codex's local session format drifted to a SQLite hybrid, and Gemini persists no thoughts to read. The earlier `rocky explain` idea is superseded; teach mode uses `rocky teach` and `explain` records.

The published package version is v3.0.0. The changelog tracks additions per release.

## Contributing

See the [contributing guide](../CONTRIBUTING.md) for setup, tests, load-bearing code, and pull-request expectations.
